// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{read_claims, sign_public};
use madops_base::record::{
    ACCOUNT_PLAN_LIMIT, Place, RecordUndoTarget, Restored, UndoItem, db_of, forbidden, invalid, json_object, not_found, one, require_account_plan_feature, rows, slug,
};
use madops_base::seams::declared::brands::SystemSender;
use madops_base::shared::domain_name::{enter_host, routable, zone_of};
use madops_base::shared::system_emails::{SYSTEM_EMAIL_KINDS, SystemEmailOverrides, canonical_system_emails};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::deps::BrandHosts;

pub const BRAND_KIND: &str = "brand";
pub const DOMAIN_KIND: &str = "brand-domain";
pub const MENU_KIND: &str = "brand-menu";

#[derive(Clone, Debug)]
pub struct BrandState {
    pub name: String,
    pub is_default: bool,
    pub logo: Value,
    pub favicon: Value,
    pub colours: Value,
    pub default_locale: String,
    pub help_url: Option<String>,
    pub terms_url: Option<String>,
    pub privacy_url: Option<String>,
    pub neutral_host: String,
    pub link_host: Option<String>,
    pub email_domain: Option<String>,
    pub email_from_name: Option<String>,
    pub layout: Value,
    pub payment_account_id: Option<String>,
    pub css: String,
    pub words: Value,
    pub system_emails: SystemEmailOverrides,
}

fn opt(value: &Option<String>) -> Value {
    value.clone().map_or(Value::Null, Value::String)
}

impl BrandState {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!(self.name));
        out.insert("isDefault".into(), json!(self.is_default));
        out.insert("logo".into(), self.logo.clone());
        out.insert("favicon".into(), self.favicon.clone());
        out.insert("colours".into(), self.colours.clone());
        out.insert("defaultLocale".into(), json!(self.default_locale));
        out.insert("helpUrl".into(), opt(&self.help_url));
        out.insert("termsUrl".into(), opt(&self.terms_url));
        out.insert("privacyUrl".into(), opt(&self.privacy_url));
        out.insert("neutralHost".into(), json!(self.neutral_host));
        out.insert("linkHost".into(), opt(&self.link_host));
        out.insert("emailDomain".into(), opt(&self.email_domain));
        out.insert("emailFromName".into(), opt(&self.email_from_name));
        out.insert("layout".into(), self.layout.clone());
        out.insert("paymentAccountId".into(), opt(&self.payment_account_id));
        out.insert("css".into(), json!(self.css));
        out.insert("words".into(), self.words.clone());
        out.insert("systemEmails".into(), serde_json::to_value(&self.system_emails).unwrap_or_else(|_| json!({})));
        Value::Object(out)
    }

    pub fn from_value(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        let value = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
        Self {
            name: text("name").unwrap_or_default(),
            is_default: state.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
            logo: value("logo"),
            favicon: value("favicon"),
            colours: value("colours"),
            default_locale: text("defaultLocale").unwrap_or_default(),
            help_url: text("helpUrl"),
            terms_url: text("termsUrl"),
            privacy_url: text("privacyUrl"),
            neutral_host: text("neutralHost").unwrap_or_default(),
            link_host: text("linkHost"),
            email_domain: text("emailDomain"),
            email_from_name: text("emailFromName"),
            layout: value("layout"),
            payment_account_id: text("paymentAccountId"),
            css: text("css").unwrap_or_default(),
            words: value("words"),
            system_emails: canonical_system_emails(&value("systemEmails")),
        }
    }

    pub fn colour(&self) -> Option<String> {
        self.colours.get("primary").and_then(Value::as_str).map(str::to_owned)
    }
}

#[derive(Clone, Debug)]
pub struct BrandRow {
    pub id: String,
    pub state: BrandState,
    pub version: i64,
    pub stored: bool,
    pub available: bool,
    pub full_branding: bool,
    pub own_domains: bool,
    pub created_at: i64,
}

pub fn default_colours() -> Value {
    json!({ "primary": "#1f6feb" })
}

pub fn default_layout() -> Value {
    json!({ "kind": "side", "collapsed": false })
}

pub fn neutral_host_for(neutral_domain: &str, id: &str, name: &str) -> String {
    let named = slug(name);
    let named = if named.is_empty() { "brand".to_owned() } else { named };
    let cut: String = named.chars().take(40).collect();
    let base = cut.strip_suffix('-').unwrap_or(&cut);
    let compact: String = id.chars().filter(|c| *c != '-').collect();
    let tail: String = compact.chars().skip(compact.chars().count().saturating_sub(8)).collect();
    format!("{base}-{tail}.{neutral_domain}")
}

pub const BRAND_COLUMNS: &str = "b.id, b.name, b.is_default, b.created_at, p.available, p.full_branding, p.own_domains, s.logo, s.favicon, s.colours, s.default_locale, s.help_url, s.terms_url, s.privacy_url, s.neutral_host,
       s.link_host, s.email_domain, s.email_from_name, s.layout, s.payment_account_id, s.css, s.words, s.system_emails, s.version::text AS version";
pub const BRAND_FROM: &str = "FROM brands b JOIN brand_plan_access p ON p.account_id = b.account_id AND p.brand_id = b.id
  LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id";

pub fn select() -> String {
    format!("SELECT {BRAND_COLUMNS} {BRAND_FROM}\n WHERE b.account_id = tenancy.account_id() AND s.deleted_at IS NULL")
}

fn non_null(value: Value) -> Option<Value> {
    if value.is_null() { None } else { Some(value) }
}

pub fn to_row(neutral_domain: &str, r: &Row) -> BrandRow {
    let id = r.string("id");
    let name = r.string("name");
    let version = r.str("version");
    let neutral_host = r.str("neutral_host").unwrap_or_else(|| neutral_host_for(neutral_domain, &id, &name));
    BrandRow {
        state: BrandState {
            is_default: r.bool("is_default").unwrap_or(false),
            logo: r.value("logo"),
            favicon: r.value("favicon"),
            colours: non_null(r.value("colours")).unwrap_or_else(default_colours),
            default_locale: r.str("default_locale").unwrap_or_else(|| "en".to_owned()),
            help_url: r.str("help_url"),
            terms_url: r.str("terms_url"),
            privacy_url: r.str("privacy_url"),
            neutral_host,
            link_host: r.str("link_host"),
            email_domain: r.str("email_domain"),
            email_from_name: r.str("email_from_name"),
            layout: non_null(r.value("layout")).unwrap_or_else(default_layout),
            payment_account_id: r.str("payment_account_id"),
            css: r.str("css").unwrap_or_default(),
            words: non_null(r.value("words")).unwrap_or_else(|| json!({})),
            system_emails: canonical_system_emails(&r.value("system_emails")),
            name,
        },
        id,
        available: r.bool("available").unwrap_or(false),
        full_branding: r.bool("full_branding").unwrap_or(false),
        own_domains: r.bool("own_domains").unwrap_or(false),
        created_at: r.ms("created_at").unwrap_or(0),
        version: version.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
        stored: version.is_some(),
    }
}

pub struct EmailOut {
    pub domain: String,
    pub from_name: String,
    pub neutral: bool,
}

pub fn email_of(b: &BrandState) -> EmailOut {
    EmailOut {
        domain: b.email_domain.clone().unwrap_or_else(|| b.neutral_host.clone()),
        from_name: b.email_from_name.clone().unwrap_or_else(|| b.name.clone()),
        neutral: b.email_domain.is_none(),
    }
}

const MAIL_LOGO_TYPES: [&str; 2] = ["image/png", "image/jpeg"];

pub async fn system_sender(
    migrator: &Db,
    neutral_domain: &str,
    images: Option<(&str, &[u8; 32])>,
    account_id: &str,
    sub_account_id: Option<&str>,
    brand_id: Option<&str>,
) -> Result<Option<SystemSender>, Error> {
    let sql = format!(
        "SELECT {BRAND_COLUMNS} {BRAND_FROM} AND s.deleted_at IS NULL
      WHERE b.account_id = $1
        AND b.id = coalesce($3::uuid, (SELECT brand_id FROM sub_accounts WHERE account_id = $1 AND id = $2),
                            (SELECT id FROM brands WHERE account_id = $1 ORDER BY is_default DESC, created_at, id LIMIT 1))"
    );
    let found = migrator.query(&sql, &[Param::from(account_id), Param::from(sub_account_id), Param::from(brand_id)]).await?;
    let Some(row) = found.first() else { return Ok(None) };
    let brand = served_settings(to_row(neutral_domain, row));
    let email = email_of(&brand.state);
    if !routable(&email.domain) {
        return Ok(None);
    }
    let shown = brand.state.logo.get("contentType").and_then(Value::as_str).is_some_and(|t| MAIL_LOGO_TYPES.contains(&t));
    let logo_url = match images {
        Some((origin, key)) if shown => Some(image_link(origin, key, account_id, &brand.id, "logo")),
        _ => None,
    };
    Ok(Some(SystemSender {
        name: email.from_name,
        address: format!("no-reply@{}", email.domain),
        brand: Some(brand.state.name.clone()),
        logo_url: Some(logo_url),
        colour: brand.state.colour(),
    }))
}

pub async fn list_brands(db: &Db, hosts: &BrandHosts) -> Result<Vec<BrandRow>, Error> {
    let found = rows(db, &format!("{} AND p.available ORDER BY b.is_default DESC, b.created_at, b.id", select()), &[]).await?;
    Ok(found.iter().map(|r| to_row(&hosts.neutral_domain, r)).collect())
}

pub async fn load_brand(db: &Db, hosts: &BrandHosts, id: &str, lock: bool) -> Result<BrandRow, Error> {
    let sql = format!("{} AND b.id = $1", select());
    let Some(found) = one(db, &sql, &[Param::from(id)]).await? else { return Err(not_found().into()) };
    let row = to_row(&hosts.neutral_domain, &found);
    if !lock {
        return Ok(row);
    }
    if !row.stored {
        db.execute(
            "INSERT INTO brand_settings (account_id, brand_id, neutral_host) VALUES (tenancy.account_id(), $1, $2)
       ON CONFLICT (account_id, brand_id) DO NOTHING",
            &[Param::from(id), Param::from(row.state.neutral_host.as_str())],
        )
        .await?;
    }
    db.query("SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
    let Some(locked) = one(db, &sql, &[Param::from(id)]).await? else { return Err(not_found().into()) };
    Ok(to_row(&hosts.neutral_domain, &locked))
}

pub fn served_settings(mut brand: BrandRow) -> BrandRow {
    if !brand.full_branding {
        brand.state.css = String::new();
        brand.state.words = json!({});
        brand.state.system_emails = SystemEmailOverrides::default();
    }
    if !brand.own_domains {
        brand.state.email_domain = None;
        brand.state.link_host = None;
    }
    brand
}

pub async fn look_here(db: &Db, hosts: &BrandHosts, sub_account_id: Option<&str>, host_brand: Option<&str>) -> Result<(String, BrandRow), Error> {
    let selected = if sub_account_id.is_some() {
        "(SELECT brand_id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1)"
    } else if host_brand.is_some() {
        "$1"
    } else {
        "(SELECT id FROM brands WHERE account_id = tenancy.account_id() ORDER BY is_default DESC, created_at LIMIT 1)"
    };
    let params: Vec<Param> = sub_account_id.or(host_brand).map(Param::from).into_iter().collect();
    let Some(found) = one(db, &format!("{} AND b.id = {selected}", select()), &params).await? else { return Err(not_found().into()) };
    let brand = to_row(&hosts.neutral_domain, &found);
    if brand.available {
        return Ok((brand.id.clone(), served_settings(brand)));
    }
    let Some(fallback) = one(db, &format!("{} AND b.is_default", select()), &[]).await? else { return Err(not_found().into()) };
    let mut served = served_settings(to_row(&hosts.neutral_domain, &fallback));
    served.state.neutral_host = brand.state.neutral_host.clone();
    Ok((brand.id, served))
}

pub async fn write_brand(db: &Db, id: &str, s: &BrandState) -> Result<i64, Error> {
    db.execute("UPDATE brands SET name = $2, is_default = $3 WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id), Param::from(s.name.as_str()), Param::from(s.is_default)]).await?;
    let jsonb = |v: &Value| if v.is_null() { Param::Null } else { Param::json(v) };
    let emails = serde_json::to_value(canonical_system_emails(&serde_json::to_value(&s.system_emails).unwrap_or(Value::Null))).unwrap_or_else(|_| json!({}));
    let updated = one(
        db,
        "UPDATE brand_settings SET logo = $2, favicon = $3, colours = $4, default_locale = $5, help_url = $6, neutral_host = $7, link_host = $8,
            email_domain = $9, email_from_name = $10, layout = $11, payment_account_id = $12, css = $13, words = $14, terms_url = $15, privacy_url = $16, system_emails = $17, deleted_at = NULL,
            version = version + 1
      WHERE account_id = tenancy.account_id() AND brand_id = $1 RETURNING version::text AS version",
        &[
            Param::from(id),
            jsonb(&s.logo),
            jsonb(&s.favicon),
            jsonb(&s.colours),
            Param::from(s.default_locale.as_str()),
            Param::from(s.help_url.as_deref()),
            Param::from(s.neutral_host.as_str()),
            Param::from(s.link_host.as_deref()),
            Param::from(s.email_domain.as_deref()),
            Param::from(s.email_from_name.as_deref()),
            jsonb(&s.layout),
            Param::from(s.payment_account_id.as_deref()),
            Param::from(s.css.as_str()),
            jsonb(&s.words),
            Param::from(s.terms_url.as_deref()),
            Param::from(s.privacy_url.as_deref()),
            Param::json(&emails),
        ],
    )
    .await?;
    let Some(updated) = updated else { return Err(Error::other(format!("brand {id} has no settings row to write"))) };
    Ok(updated.i64("version").unwrap_or(0))
}

pub async fn insert_brand(db: &Db, id: &str, s: &BrandState) -> Result<i64, Error> {
    db.execute("INSERT INTO brands (account_id, id, name, is_default) VALUES (tenancy.account_id(), $1, $2, $3)", &[Param::from(id), Param::from(s.name.as_str()), Param::from(s.is_default)]).await?;
    db.execute(
        "INSERT INTO brand_settings (account_id, brand_id, neutral_host) VALUES (tenancy.account_id(), $1, $2)
     ON CONFLICT (account_id, brand_id) DO NOTHING",
        &[Param::from(id), Param::from(s.neutral_host.as_str())],
    )
    .await?;
    write_brand(db, id, s).await
}

pub async fn remove_brand(db: &Db, id: &str, path: &str) -> Result<i64, Error> {
    let subs = rows(
        db,
        "SELECT name, NOT tenancy.sub_account_live(account_id, id) AS trashed FROM sub_accounts WHERE account_id = tenancy.account_id() AND brand_id = $1 AND purged_at IS NULL ORDER BY name",
        &[Param::from(id)],
    )
    .await?;
    if !subs.is_empty() {
        let trashed = |r: &Row| r.bool("trashed") == Some(true);
        let names: Vec<String> = subs.iter().map(|s| if trashed(s) { format!("{} (in the trash)", s.string("name")) } else { s.string("name") }).collect();
        let more = if subs.iter().any(trashed) { " Restore one in the trash to move it, or delete the Brand once it is purged." } else { "" };
        return Err(invalid(path, format!("Move these Sub-accounts to another Brand first: {}.{more}", names.join(", "))).into());
    }
    let live = rows(db, "SELECT host FROM brand_domains WHERE account_id = tenancy.account_id() AND brand_id = $1 AND removed_at IS NULL ORDER BY host", &[Param::from(id)]).await?;
    if !live.is_empty() {
        let hosts: Vec<String> = live.iter().map(|d| d.string("host")).collect();
        return Err(invalid(path, format!("Remove the Brand's domains first: {}.", hosts.join(", "))).into());
    }
    let updated = one(
        db,
        "UPDATE brand_settings SET deleted_at = now(), version = version + 1 WHERE account_id = tenancy.account_id() AND brand_id = $1 RETURNING version::text AS version",
        &[Param::from(id)],
    )
    .await?;
    Ok(updated.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub async fn brand_version(db: &Db, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, "SELECT version::text AS version FROM brand_settings WHERE account_id = tenancy.account_id() AND brand_id = $1 FOR UPDATE", &[Param::from(id)]).await?;
    Ok(row.and_then(|r| r.i64("version")))
}

pub fn log_brand(ctx: &Ctx, id: &str, before: Option<(&BrandState, i64)>, after: (Option<&BrandState>, i64)) {
    ctx.activity.change(ChangeLine::new(
        BRAND_KIND,
        id,
        before.map(|(state, _)| json_object(&state.to_value())),
        after.0.map(|state| json_object(&state.to_value())),
        before.map(|(_, version)| version),
        after.1,
    ));
}

pub fn unchanged_brand(before: &BrandState, after: &BrandState) -> bool {
    stringify(&before.to_value()) == stringify(&after.to_value())
}

pub async fn domains_of(db: &Db, brand_ids: &[String], edge_target: Option<&str>) -> Result<HashMap<String, Vec<Value>>, Error> {
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    if brand_ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT brand_id, host, purpose, status, token, certificate FROM brand_serving_domains
      WHERE account_id = tenancy.account_id() AND brand_id = ANY ($1::uuid[]) AND removed_at IS NULL ORDER BY created_at, host",
        &[Param::array(brand_ids)],
    )
    .await?;
    for d in &found {
        out.entry(d.string("brand_id")).or_default().push(domain_out(&d.string("brand_id"), &d.string("host"), &d.string("purpose"), &d.string("status"), &d.string("token"), &d.string("certificate"), edge_target));
    }
    Ok(out)
}

pub fn verification_name(host: &str) -> String {
    format!("_brand-verify.{host}")
}

pub async fn require_link_domain(db: &Db, brand_id: &str, host: &str, path: &str) -> Result<(), Error> {
    let domain = one(
        db,
        "SELECT purpose, status, token FROM brand_domains WHERE account_id = tenancy.account_id() AND brand_id = $1 AND host = $2 AND removed_at IS NULL",
        &[Param::from(brand_id), Param::from(host)],
    )
    .await?;
    let Some(domain) = domain.filter(|d| d.str("purpose").as_deref() == Some("links")) else {
        return Err(invalid(path, format!("{host} is not a link domain of this Brand; add it with purpose \"links\" first. The link domain is unchanged.")).into());
    };
    if domain.str("status").as_deref() != Some("verified") {
        return Err(invalid(
            path,
            format!(
                "{host} has not passed its ownership check: add a TXT record named {} with the value {}, then verify it. The link domain is unchanged.",
                verification_name(host),
                domain.string("token")
            ),
        )
        .into());
    }
    Ok(())
}

pub fn domain_out(brand_id: &str, host: &str, purpose: &str, status: &str, token: &str, certificate: &str, edge_target: Option<&str>) -> Value {
    let zone = zone_of(host);
    let record = |kind: &str, name: &str, value: &str| json!({ "type": kind, "name": name, "enterHost": enter_host(name, &zone), "value": value });
    let mut records = vec![record("TXT", &verification_name(host), token)];
    if let (Some(target), true) = (edge_target, purpose != "email") {
        records.push(record("CNAME", host, target));
    }
    json!({
        "brandId": brand_id,
        "host": host,
        "purpose": purpose,
        "status": status,
        "verification": { "type": "TXT", "name": verification_name(host), "value": token },
        "zone": zone,
        "records": records,
        "certificate": certificate,
    })
}

async fn sub_accounts_of(db: &Db, brand_ids: &[String]) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if brand_ids.is_empty() {
        return Ok(out);
    }
    let found = rows(db, "SELECT brand_id, id FROM sub_accounts WHERE account_id = tenancy.account_id() AND brand_id = ANY ($1::uuid[]) ORDER BY name, id", &[Param::array(brand_ids)]).await?;
    for s in &found {
        out.entry(s.string("brand_id")).or_default().push(s.string("id"));
    }
    Ok(out)
}

pub fn image_link(image_origin: &str, key: &[u8; 32], account_id: &str, brand_id: &str, which: &str) -> String {
    format!("{image_origin}/brand-images/{}", sign_public(key, &json!({ "a": account_id, "b": brand_id, "w": which })))
}

pub fn brand_image_link(hosts: &BrandHosts, account_id: &str, brand_id: &str, which: &str) -> String {
    image_link(&hosts.image_origin, &hosts.key, account_id, brand_id, which)
}

pub fn read_image_link(key: &[u8; 32], token: &str) -> Option<(String, String, &'static str)> {
    let claims = read_claims(key, token)?;
    let a = claims.get("a").and_then(Value::as_str)?.to_owned();
    let b = claims.get("b").and_then(Value::as_str)?.to_owned();
    let w = match claims.get("w").and_then(Value::as_str) {
        Some("logo") => "logo",
        Some("favicon") => "favicon",
        _ => return None,
    };
    Some((a, b, w))
}

pub async fn brands_out(db: &Db, hosts: &BrandHosts, account_id: &str, brands: &[BrandRow]) -> Result<Vec<Value>, Error> {
    let ids: Vec<String> = brands.iter().map(|b| b.id.clone()).collect();
    let domains = domains_of(db, &ids, hosts.edge_target.as_deref()).await?;
    let subs = sub_accounts_of(db, &ids).await?;
    Ok(brands
        .iter()
        .map(|stored| {
            let b = served_settings(stored.clone());
            let s = &b.state;
            let own = domains.get(&b.id).cloned().unwrap_or_default();
            let app = own.iter().find(|d| d["purpose"] == "app" && d["status"] == "verified").and_then(|d| d["host"].as_str()).map(str::to_owned);
            let email = email_of(s);
            json!({
                "id": b.id,
                "name": s.name,
                "isDefault": s.is_default,
                "logoUrl": if s.logo.is_null() { Value::Null } else { json!(brand_image_link(hosts, account_id, &b.id, "logo")) },
                "faviconUrl": if s.favicon.is_null() { Value::Null } else { json!(brand_image_link(hosts, account_id, &b.id, "favicon")) },
                "colours": s.colours,
                "defaultLocale": s.default_locale,
                "helpUrl": s.help_url,
                "termsUrl": s.terms_url,
                "privacyUrl": s.privacy_url,
                "appHost": app.unwrap_or_else(|| s.neutral_host.clone()),
                "domains": own,
                "linkHost": s.link_host.clone().unwrap_or_else(|| s.neutral_host.clone()),
                "email": { "domain": email.domain, "fromName": email.from_name, "neutral": email.neutral },
                "layout": s.layout,
                "paymentAccountId": s.payment_account_id,
                "subAccountIds": subs.get(&b.id).cloned().unwrap_or_default(),
                "css": s.css,
                "words": s.words,
                "createdAt": iso_ms(b.created_at),
            })
        })
        .collect())
}

pub async fn brand_out(db: &Db, hosts: &BrandHosts, account_id: &str, brand: &BrandRow) -> Result<Value, Error> {
    brands_out(db, hosts, account_id, std::slice::from_ref(brand)).await?.into_iter().next().ok_or_else(|| Error::other("a Brand went missing while it was written"))
}

pub const BRANDS_BY_ACCOUNT: &str = "Brands are managed by the Account";

pub fn require_account_scope(ctx: &Ctx, what: &str) -> Result<(), Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(forbidden(format!("{what}, not from a Sub-account; switch to the Account to change it."), None).into());
    }
    Ok(())
}

pub async fn name_taken(db: &Db, name: &str, except: Option<&str>) -> Result<bool, Error> {
    Ok(one(
        db,
        "SELECT 1 FROM brands b WHERE b.account_id = tenancy.account_id() AND lower(b.name) = lower($1) AND ($2::uuid IS NULL OR b.id <> $2)
          AND NOT EXISTS (SELECT 1 FROM brand_settings s WHERE s.account_id = b.account_id AND s.brand_id = b.id AND s.deleted_at IS NOT NULL)",
        &[Param::from(name), Param::from(except)],
    )
    .await?
    .is_some())
}

fn restored_state(state: &Value) -> BrandState {
    let mut full = Map::new();
    full.insert("termsUrl".into(), Value::Null);
    full.insert("privacyUrl".into(), Value::Null);
    full.insert("systemEmails".into(), json!({}));
    if let Value::Object(given) = state {
        for (key, value) in given {
            full.insert(key.clone(), value.clone());
        }
    }
    BrandState::from_value(&Value::Object(full))
}

pub struct BrandUndo;

#[async_trait]
impl RecordUndoTarget for BrandUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("brands".to_owned(), RoleAction::ManageSettings))
    }

    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        brand_version(db, id).await
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            return Ok(Restored { version: remove_brand(db, id, "entryId").await?, ..Restored::default() });
        }
        let s = restored_state(state);
        if name_taken(db, &s.name, Some(id)).await? {
            return Err(invalid("entryId", format!("Another Brand is named {} now; rename it first.", s.name)).into());
        }
        db.execute(
            "INSERT INTO brand_settings (account_id, brand_id, neutral_host) VALUES (tenancy.account_id(), $1, $2) ON CONFLICT (account_id, brand_id) DO NOTHING",
            &[Param::from(id), Param::from(s.neutral_host.as_str())],
        )
        .await?;
        Ok(Restored { version: write_brand(db, id, &s).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, _place: &Place, id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let found = one(db, "SELECT name FROM brands WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
        Ok(Some(match found {
            Some(row) => format!("the Brand is named {}", row.string("name")),
            None => "the Brand was deleted".to_owned(),
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(now) = one(db, &format!("{} AND b.id = $1", select()), &[Param::from(item.record_id.as_str())]).await? else { continue };
            let before = item.was.as_ref().filter(|w| !w.is_null());
            let field = |key: &str| before.and_then(|b| b.get(key));
            let emails = canonical_system_emails(&now.value("system_emails"));
            let css = now.str("css").unwrap_or_default();
            let words = now.value("words");
            let words_added = words.as_object().is_some_and(|all| {
                all.iter().any(|(locale, words)| {
                    words.as_object().is_some_and(|words| words.iter().any(|(key, value)| Some(value) != field("words").and_then(|w| w.get(locale)).and_then(|w| w.get(key))))
                })
            });
            let emails_added = SYSTEM_EMAIL_KINDS.iter().any(|kind| {
                let next = emails.get(*kind);
                let previous = field("systemEmails").and_then(|e| e.get(kind.as_str()));
                let differs = |part: &str, value: Option<&String>| value.is_some_and(|v| previous.and_then(|p| p.get(part)).and_then(Value::as_str) != Some(v.as_str()));
                next.is_some_and(|n| differs("subject", n.subject.as_ref()) || differs("body", n.body.as_ref()))
            });
            let adds_look = (now.bool("is_default") != Some(true) && before.is_none())
                || (!css.is_empty() && field("css").and_then(Value::as_str) != Some(css.as_str()))
                || words_added
                || emails_added;
            if adds_look {
                require_account_plan_feature(ctx, "branding", "entryId").await?;
            }
            let email_domain = now.str("email_domain").filter(|d| !d.is_empty());
            let link_host = now.str("link_host").filter(|h| !h.is_empty());
            let new_email = email_domain.as_deref().is_some_and(|d| field("emailDomain").and_then(Value::as_str) != Some(d));
            let new_link = link_host.as_deref().is_some_and(|h| field("linkHost").and_then(Value::as_str) != Some(h));
            if new_email || new_link {
                require_account_plan_feature(ctx, "brand-domains", "entryId").await?;
            }
            if let Some(link_host) = link_host {
                require_link_domain(db, &item.record_id, &link_host, "entryId").await?;
            }
        }
        Ok(())
    }
}
