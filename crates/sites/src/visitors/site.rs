// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{Place, forbidden, not_found, one, rows};
use madops_base::shared::words::language_of;
use madops_base::tool::PublicToken;
use regex::Regex;
use serde_json::{Map, Value};

use crate::format::{Files, site_of};
use crate::store::{LoadOptions, ProjectRow, load_project};
use crate::url::{WebUrl, parse};
use crate::visitors::place::{CLICK_KEPT_MS, Click, CLICK_KINDS, click_of};
pub use madops_base::digest::sha256_hex as device_hash;

pub const SITE_TOKEN: &str = "sites.site";
pub const TRACKING_TOKEN: &str = "sites.tracking";
pub const TRACKING_PREFIX: &str = "trk_";

static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9]{8,40}$").expect("site key"));

pub fn site_key_of(host: &str, sites_domain: &str) -> Option<String> {
    let suffix = format!(".{}", sites_domain.to_lowercase());
    let h = host.to_lowercase();
    let key = h.strip_suffix(&suffix)?;
    KEY.is_match(key).then(|| key.to_owned())
}

pub fn visitor_token(sites_domain: String) -> Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> {
    Arc::new(move |input: &Value| {
        if let Some(key) = input.get("siteKey").and_then(Value::as_str) {
            return Some(PublicToken { kind: (if key.starts_with(TRACKING_PREFIX) { TRACKING_TOKEN } else { SITE_TOKEN }).to_owned(), value: key.to_owned() });
        }
        let host = parse(input.get("url").and_then(Value::as_str)?)?.hostname;
        site_key_of(&host, &sites_domain).map(|key| PublicToken { kind: SITE_TOKEN.to_owned(), value: key })
    })
}

#[derive(Clone, Debug)]
pub struct LivePage {
    pub id: String,
    pub path: String,
    pub index: usize,
}

pub enum Where {
    Site { url: WebUrl, project: Box<ProjectRow>, files: Files, page: Option<LivePage> },
    Outside { url: WebUrl, hosts: Vec<String>, consent: Value },
}

impl Where {
    pub fn url(&self) -> &WebUrl {
        match self {
            Self::Site { url, .. } | Self::Outside { url, .. } => url,
        }
    }
}

impl Where {
    pub async fn language(&self, db: &Db, place: &Place) -> Result<&'static str, Error> {
        let Self::Site { url, files, .. } = self else { return page_language(db, place, None).await };
        let site = site_of(files);
        let first = url.pathname.split('/').nth(1).unwrap_or("").to_lowercase();
        let others = site.pointer("/languages/others").and_then(Value::as_array);
        let own = others.into_iter().flatten().filter_map(Value::as_str).find(|l| *l == first);
        page_language(db, place, own.or_else(|| site.pointer("/languages/default").and_then(Value::as_str))).await
    }
}

pub async fn page_language(db: &Db, place: &Place, page: Option<&str>) -> Result<&'static str, Error> {
    match language_of(page) {
        "en" => place_language(db, place).await,
        language => Ok(language),
    }
}

fn trimmed(path: &str) -> String {
    if path.chars().count() > 1 { path.trim_end_matches('/').to_owned() } else { path.to_owned() }
}

pub fn page_at(files: &Files, path: &str) -> Option<LivePage> {
    let site = site_of(files);
    let wanted = trimmed(&path.to_lowercase());
    let languages: Vec<String> = site.pointer("/languages/others").and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    for (index, page) in site.get("pages").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().enumerate() {
        let page_path = page.get("path").and_then(Value::as_str).unwrap_or("");
        let own = trimmed(&page_path.to_lowercase());
        let found = || Some(LivePage { id: page.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), path: page_path.to_owned(), index });
        if own == wanted {
            return found();
        }
        for language in &languages {
            let prefixed = if own == "/" { format!("/{language}") } else { format!("/{language}{own}") };
            if prefixed == wanted {
                return found();
            }
        }
    }
    None
}

pub fn parse_url(text: &str) -> Result<WebUrl, Error> {
    match parse(text) {
        Some(url) if url.protocol == "https:" || url.protocol == "http:" => Ok(url),
        _ => Err(not_found().into()),
    }
}

pub async fn where_is(db: &Db, place: &Place, sites_domain: &str, now: &str, url_text: &str, site_key: Option<&str>) -> Result<Where, Error> {
    let url = parse_url(url_text)?;
    let host = url.hostname.to_lowercase();
    if let Some(key) = site_key.filter(|k| k.starts_with(TRACKING_PREFIX)) {
        let install = one(db, "SELECT hosts, consent FROM sites_tracking WHERE sub_account_id = $1 AND account_id = $2 AND install_key = $3 AND deleted_at IS NULL", params![&place.sub_account_id, &place.account_id, key]).await?;
        let Some(install) = install else { return Err(not_found().into()) };
        let hosts: Vec<String> = install.value("hosts").as_array().map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        if !hosts.contains(&host) {
            return Err(forbidden(&format!("The tracking script is not set up for {host}; list the host first."), None).into());
        }
        return Ok(Where::Outside { url, hosts, consent: install.value("consent") });
    }
    let own_key = site_key_of(&host, sites_domain);
    let key = site_key.map(str::to_owned).or_else(|| own_key.clone());
    let id = match key {
        Some(key) if own_key.is_some() => one(db, "SELECT id FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND site_key = $3", params![&place.sub_account_id, &place.account_id, key]).await?.map(|r| r.string("id")),
        _ => one(
            db,
            "SELECT p.id FROM sites_domains d JOIN sites_projects p ON p.sub_account_id = d.sub_account_id AND p.account_id = d.account_id AND p.id = d.project_id
            WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.status = 'verified' AND (d.host = $3 OR (d.root_mode = 'redirect-to-www' AND 'www.' || d.host = $3))
              AND ($4::text IS NULL OR p.site_key = $4) LIMIT 1",
            params![&place.sub_account_id, &place.account_id, &host, site_key],
        )
        .await?
        .map(|r| r.string("id")),
    };
    let Some(id) = id else { return Err(not_found().into()) };
    let project = load_project(db, place, &id, now, LoadOptions::default()).await?;
    let Some(project) = project.filter(|p| !p.live.is_null()) else { return Err(not_found().into()) };
    let version = project.live.get("version").cloned().unwrap_or(Value::Null);
    let live = one(
        db,
        "SELECT files FROM sites_versions WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4",
        params![&place.sub_account_id, &place.account_id, &project.id, madops_base::db::Param::from_value(&version)],
    )
    .await?;
    let files = match live.map(|r| r.value("files")) {
        Some(Value::Object(files)) => files,
        _ => project.files.clone(),
    };
    let page = page_at(&files, &url.pathname);
    Ok(Where::Site { url, project: Box::new(project), files, page })
}

pub struct DeviceContact {
    pub contact_id: String,
    pub verified: bool,
}

pub async fn contact_of_device(db: &Db, place: &Place, hash: &str, captured: bool) -> Result<Option<DeviceContact>, Error> {
    let found = one(
        db,
        "SELECT contact_id, verified FROM (
       (SELECT contact_id, created_at AS at, true AS verified, 0 AS rank FROM sites_submissions
         WHERE sub_account_id = $1 AND account_id = $2 AND device_hash = $3 AND $4::boolean AND contact_id IS NOT NULL AND status = 'finished' AND deleted_at IS NULL
         ORDER BY created_at DESC, id DESC LIMIT 1)
       UNION ALL
       (SELECT contact_id, at, verified, 1 AS rank FROM sites_device_contacts WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3)
     ) d ORDER BY at DESC, rank LIMIT 1",
        params![&place.sub_account_id, &place.account_id, hash, captured],
    )
    .await?;
    Ok(found.map(|r| DeviceContact { contact_id: r.string("contact_id"), verified: r.bool("verified").unwrap_or(false) }))
}

pub async fn join_device(db: &Db, place: &Place, hash: &str, contact_id: &str, verified: bool) -> Result<u64, Error> {
    let joined = db
        .execute(
            "UPDATE sites_visits SET contact_id = $4, unverified = NOT $5::boolean
      WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 AND contact_id IS NULL AND project_id IS NULL AND ($5::boolean OR kind = 'event')",
            params![&place.sub_account_id, &place.account_id, hash, contact_id, verified],
        )
        .await?;
    Ok(joined)
}

pub async fn last_click(db: &Db, place: &Place, hash: &str, now: &str) -> Result<Option<Click>, Error> {
    let since = iso_ms(parse_instant_ms(now).unwrap_or(0) - CLICK_KEPT_MS);
    let found = one(
        db,
        "SELECT click_id, click_kind FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 AND click_id IS NOT NULL AND at > $4::timestamptz AND at <= $5::timestamptz
      ORDER BY at DESC LIMIT 1",
        params![&place.sub_account_id, &place.account_id, hash, since, now],
    )
    .await?;
    Ok(found.and_then(|r| {
        let kind = r.string("click_kind");
        CLICK_KINDS.iter().find(|k| **k == kind).map(|kind| Click { id: r.string("click_id"), kind })
    }))
}

pub async fn visit_now(db: &Db, place: &Place, hash: &str) -> Result<Option<String>, Error> {
    let last = one(db, "SELECT visit_id FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, hash]).await?;
    Ok(last.map(|r| r.string("visit_id")))
}

pub async fn submission_source(db: &Db, place: &Place, page_url: Option<&str>, referrer: Option<&str>, device: Option<&str>, now: &str) -> Result<Value, Error> {
    let mut utm = Map::new();
    if let Some(url) = page_url.filter(|u| !u.is_empty()).and_then(parse) {
        for (key, value) in url.params {
            if key.starts_with("utm_") {
                utm.insert(key, Value::String(value));
            }
        }
    }
    let click = match click_of(page_url) {
        Some(click) => Some(click),
        None => match device {
            Some(device) => last_click(db, place, device, now).await?,
            None => None,
        },
    };
    Ok(serde_json::json!({ "referrer": referrer, "utm": utm, "click": click.map(|c| c.to_json()) }))
}

pub async fn visitor_hosts(db: &Db, place: &Place, sites_domain: &str, form_base: &str, tracking: bool, forms: bool) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT p.site_key || '.' || $3 AS host FROM sites_projects p
      WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.live IS NOT NULL AND p.deleted_at IS NULL AND p.purged_at IS NULL
     UNION SELECT d.host FROM sites_domains d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.status = 'verified' AND d.purpose = 'site'
     UNION SELECT 'www.' || d.host FROM sites_domains d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.status = 'verified' AND d.root_mode = 'redirect-to-www'
     UNION SELECT unnest(t.hosts) FROM sites_tracking t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.deleted_at IS NULL AND $4",
        params![&place.sub_account_id, &place.account_id, sites_domain.to_lowercase(), tracking],
    )
    .await?;
    let mut hosts: Vec<String> = found.iter().map(|r| r.string("host").to_lowercase()).collect();
    if forms && let Some(base) = parse(form_base) {
        hosts.push(base.host.to_lowercase());
    }
    let mut seen = Vec::new();
    for host in hosts {
        if !seen.contains(&host) {
            seen.push(host);
        }
    }
    Ok(seen)
}
