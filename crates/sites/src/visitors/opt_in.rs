// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::Place;
use madops_base::urls::url_join;
use serde_json::{Map, Value, json};

use crate::format::site_of;
use crate::split_tests::split_version_for;
use crate::tools::consent_banner::choice_of_device;
use crate::visitors::consent::{banner_of, default_banner, may_track, region_of, tracking_banner_of};
use crate::visitors::place::campaign_of;
use crate::visitors::site::{Where, where_is};

pub const OPTED_IN: &str = "sites.opt-in";

pub struct SubmissionVisitor {
    pub hash: Option<String>,
    pub country: Option<Option<String>>,
}

pub struct SubmissionVisit {
    pub where_: Option<Where>,
    pub tracked: bool,
    pub hash: Option<String>,
    pub ads: Option<bool>,
}

pub async fn submission_visit(db: &Db, place: &Place, sites_domain: &str, at: &str, page_url: Option<&str>, visitor: SubmissionVisitor, site_key: Option<&str>) -> Result<SubmissionVisit, Error> {
    let mut where_ = None;
    if let Some(page_url) = page_url {
        match where_is(db, place, sites_domain, at, page_url, site_key).await {
            Ok(found) => where_ = Some(found),
            Err(Error::Tool(_)) => {}
            Err(other) => return Err(other),
        }
    }
    let choice = match &visitor.hash {
        Some(hash) => choice_of_device(db, place, hash).await?,
        None => None,
    };
    let banner = match &where_ {
        Some(Where::Site { project, .. }) => banner_of(&project.settings),
        Some(Where::Outside { consent, .. }) => tracking_banner_of(Some(consent)),
        None => default_banner(),
    };
    let mode = match &visitor.country {
        None => if banner.regions.iter().any(|(_, mode)| mode == "ask") { "ask" } else { "off" }.to_owned(),
        Some(country) => banner.mode(region_of(country.as_deref())).to_owned(),
    };
    let ads = match &where_ {
        Some(Where::Site { .. }) if mode != "off" => choice.as_ref().map(|c| c["marketing"] == true),
        _ => None,
    };
    Ok(SubmissionVisit { where_, ads, tracked: may_track(&mode, choice.as_ref()), hash: visitor.hash })
}

pub async fn page_place_of(db: &Db, place: &Place, sites_domain: &str, at: &str, page_url: &str) -> Result<Option<Map<String, Value>>, Error> {
    let nobody = SubmissionVisitor { hash: None, country: None };
    let visit = submission_visit(db, place, sites_domain, at, Some(page_url), nobody, None).await?;
    if let Some(step) = funnel_step_of(db, place, &visit).await? {
        return Ok(Some(step));
    }
    let Some(Where::Site { page: Some(page), .. }) = &visit.where_ else { return Ok(None) };
    Ok(Some(Map::from_iter([("pageId".to_owned(), json!(page.id))])))
}

pub fn next_step_of(visit: &SubmissionVisit) -> Option<String> {
    let Some(Where::Site { url, project, files, page: Some(page) }) = &visit.where_ else { return None };
    if project.type_ != "funnel" {
        return None;
    }
    let site = site_of(files);
    let next = site.get("pages").and_then(Value::as_array).and_then(|p| p.get(page.index + 1))?;
    url_join(&url.href, next.get("path").and_then(Value::as_str).unwrap_or(""))
}

pub fn touch_of(visit: &SubmissionVisit, page_url: Option<&str>, referrer: Option<&str>) -> Option<Value> {
    if visit.tracked { campaign_of(page_url, referrer) } else { None }
}

pub async fn funnel_step_of(db: &Db, place: &Place, visit: &SubmissionVisit) -> Result<Option<Map<String, Value>>, Error> {
    let Some(Where::Site { url, project, page: Some(page), .. }) = &visit.where_ else { return Ok(None) };
    if project.type_ != "funnel" {
        return Ok(None);
    }
    let testing = split_version_for(db, place, &project.id, &page.id, None).await?.is_some();
    let version = if testing { Some(if url.param("ps-split") == Some("b") { "b" } else { "a" }) } else { None };
    let step = json!({
        "visitorId": if visit.tracked { visit.hash.clone() } else { None },
        "pageId": page.id,
        "funnelId": project.id,
        "step": (page.index + 1).to_string(),
        "version": version,
    });
    Ok(step.as_object().cloned())
}

pub async fn opt_in_of(db: &Db, place: &Place, at: &str, id: &str, contact_id: Option<&str>, visit: &SubmissionVisit) -> Result<Option<Value>, Error> {
    let Some(contact_id) = contact_id else { return Ok(None) };
    let Some(step) = funnel_step_of(db, place, visit).await? else { return Ok(None) };
    let mut out = Map::new();
    out.insert("optInId".into(), json!(id));
    out.insert("at".into(), json!(at));
    out.insert("contactId".into(), json!(contact_id));
    out.extend(step);
    Ok(Some(Value::Object(out)))
}
