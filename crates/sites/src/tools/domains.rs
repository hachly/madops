// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, not_found, one, place_of, record_tool, rows};
use madops_base::seams::declared::brands::{PortalDomain, PortalDomains};
use madops_base::seams::edge::{DnsRecord, EdgeError, EdgeProvider, edge_or_none, system_dns};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::shared::domain_name::zone_of;
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, WhenPaused, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform, params};
use rand::RngExt;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::deps::{Deps, deps, now_iso};
use crate::format::Problem;
use crate::save::refuse;
use crate::serve::{Mode, routing};
use crate::store::{LoadOptions, MODULE, check_suspension, require_project};
use crate::tools::projects::EMPTIED;

pub const DOMAIN_KIND: &str = "sites-domain";
const CHALLENGE_PREFIX: &str = "_madops-challenge";
const IN_USE: &str = "This domain is in use elsewhere, so it cannot be connected here.";
pub const RECHECK_TOOL: &str = "sites.domains.recheck";
const RECHECK_BATCH: i64 = 20;
const CHALLENGE_KEPT: &str = "7 days";
const CHECKED_FOR: &str = "7 days";
const CHECK_UPLOAD: &str = "sites.domains.check-upload";

pub(super) async fn plan_domain_check(db: &Db, id: &str, now: i64, delay: i64) -> Result<(), Error> {
    schedule_event(db, &ScheduledEventInput {
        record_kind: Some(DOMAIN_KIND.to_owned()),
        record_id: Some(id.to_owned()),
        tool: Some(CHECK_UPLOAD.to_owned()),
        now: Some(now),
        ..ScheduledEventInput::new(format!("sites.domain-check:{id}"), "sites.domain-check", now + delay)
    }).await
}

const COLUMNS: &str = "id, project_id, purpose, host, status, challenge, root_mode, certificate, suspended_reason, version::text AS row_version";

#[derive(Clone)]
struct DomainRow {
    id: String,
    project_id: Option<String>,
    purpose: String,
    host: String,
    status: String,
    challenge: String,
    root_mode: Option<String>,
    certificate: Option<String>,
    suspended_reason: Option<String>,
    row_version: i64,
}

impl DomainRow {
    fn from_row(row: &madops_base::db::Row) -> Self {
        Self {
            id: row.string("id"),
            project_id: row.str("project_id"),
            purpose: row.string("purpose"),
            host: row.string("host"),
            status: row.string("status"),
            challenge: row.string("challenge"),
            root_mode: row.str("root_mode"),
            certificate: row.str("certificate"),
            suspended_reason: row.str("suspended_reason"),
            row_version: row.i64("row_version").unwrap_or(0),
        }
    }

    fn redirects(&self) -> bool {
        self.root_mode.as_deref() == Some("redirect-to-www")
    }

    fn served(&self) -> String {
        if self.redirects() { format!("www.{}", self.host) } else { self.host.clone() }
    }

    fn bound_at_edge(&self) -> bool {
        self.status != "removed" && self.certificate.is_some()
    }

    fn state(&self) -> Value {
        json!({
            "projectId": self.project_id,
            "purpose": self.purpose,
            "host": self.host,
            "status": self.status,
            "rootMode": self.root_mode,
            "certificate": self.certificate,
            "suspendedReason": self.suspended_reason,
        })
    }
}

pub(super) fn domain_host() -> Schema {
    z::string().max(253).regex(r"^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?)+\.?$", Some("Write a domain name such as www.example.com."))
}

pub(super) fn domain_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("projectId", ID.clone().nullable()),
        ("purpose", z::enumeration(&["site", "portal"])),
        ("host", z::string()),
        ("status", z::enumeration(&["pending", "verified", "suspended", "removed"])),
        ("records", z::array(z::object([("type", z::string()), ("host", z::string()), ("value", z::string())]))),
        ("rootMode", z::enumeration(&["flatten", "redirect-to-www"]).nullable()),
        ("notice", z::string().nullable()),
        ("certificate", z::enumeration(&["pending", "issued"]).nullable()),
    ])
}

static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$").expect("host"));
static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://").expect("scheme"));
static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/[^\n\r\u{2028}\u{2029}]*$").expect("path"));

pub fn normal_host(raw: &str) -> Option<String> {
    let lowered = js::to_lower(js::trim(raw));
    let unschemed = SCHEME.replace(&lowered, "").into_owned();
    let unpathed = PATH.replace(&unschemed, "").into_owned();
    let host = unpathed.strip_suffix('.').unwrap_or(&unpathed).to_owned();
    (HOST.is_match(&host) && host.len() <= 253).then_some(host)
}

async fn lock_version_of(db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, "SELECT version::text AS version FROM sites_domains WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, id]).await?;
    Ok(row.and_then(|r| r.i64("version")))
}

pub struct DomainTarget;

#[async_trait]
impl RecordUndoTarget for DomainTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let text = |key: &str| state.get(key).filter(|v| !v.is_null()).map_or(Param::Null, Param::from);
        let status = state.get("status").and_then(Value::as_str).unwrap_or("removed").to_owned();
        if let Some(back) = state.get("projectId").and_then(Value::as_str).filter(|_| status == "verified") {
            let row = load(db, place, record_id, true).await?;
            if row.project_id.as_deref() != Some(back) {
                refuse_dark(db, place, &row, back).await?;
            }
        }
        let row = one(
            db,
            "UPDATE sites_domains SET status = $4, certificate = $5, suspended_reason = $6, project_id = coalesce($7::uuid, project_id), deleted_at = CASE WHEN $4 = 'removed' THEN now() END, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(record_id), Param::from(status.as_str()), text("certificate"), text("suspendedReason"), text("projectId")],
        )
        .await?;
        let Some(row) = row else { return Err(Error::other(format!("domain {record_id} is gone"))) };
        Ok(Restored { version: row.i64("version").unwrap_or(0), ..Restored::default() })
    }
}

pub fn domain_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(DOMAIN_KIND, Arc::new(DomainTarget))]
}

pub struct SitesPortalDomains(pub Platform);

#[async_trait]
impl PortalDomains for SitesPortalDomains {
    async fn list(&self) -> Result<Vec<PortalDomain>, Error> {
        let found = self
            .0
            .database
            .system(|db| async move {
                Ok(db
                    .query(
                        "SELECT d.account_id, s.brand_id, d.host, d.sub_account_id FROM sites_domains d
         JOIN sub_accounts s ON s.id = d.sub_account_id AND s.account_id = d.account_id
        WHERE d.purpose = 'portal' AND d.status = 'verified' AND s.deleted_at IS NULL",
                        &[],
                    )
                    .await?)
            })
            .await?;
        Ok(found.iter().map(|r| PortalDomain { account_id: r.string("account_id"), brand_id: r.string("brand_id"), host: r.string("host"), sub_account_id: r.string("sub_account_id") }).collect())
    }
}

struct Holder {
    trashed: bool,
    name: Option<String>,
}

async fn holder_of(platform: &Platform, host: &str, served: &str, except: Option<&str>, account_id: &str, user_id: Option<&str>) -> Result<Option<Holder>, Error> {
    let args = vec![Param::from(host), Param::from(served), Param::from(account_id), user_id.map_or(Param::Null, Param::from), except.map_or(Param::Null, Param::from)];
    let found = platform
        .database
        .system(move |db| async move {
            Ok(db
                .query(
                    "SELECT NOT tenancy.sub_account_live(d.account_id, d.sub_account_id) AS trashed,
              CASE WHEN NOT tenancy.sub_account_live(d.account_id, d.sub_account_id) AND d.account_id = $3::uuid AND EXISTS (
                SELECT 1 FROM users u WHERE u.account_id = d.account_id AND u.id = $4::uuid
                   AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = d.sub_account_id)))
              THEN s.name END AS name
         FROM sites_domains d JOIN sub_accounts s ON s.id = d.sub_account_id AND s.account_id = d.account_id
        WHERE (d.status = 'verified' OR (d.status IN ('pending', 'suspended') AND d.certificate IS NOT NULL))
          AND (d.host = $1 OR (CASE WHEN d.root_mode = 'redirect-to-www' THEN 'www.' || d.host ELSE d.host END) = $2)
          AND d.id IS DISTINCT FROM $5::uuid
        LIMIT 1",
                    &args,
                )
                .await?)
        })
        .await?;
    Ok(found.first().map(|r| Holder { trashed: r.bool("trashed").unwrap_or(false), name: r.str("name") }))
}

struct RedirectAddress(String);

struct Domains {
    deps: Arc<Deps>,
    edge: Arc<dyn EdgeProvider>,
    redirect_address: Option<Arc<RedirectAddress>>,
}

impl Domains {
    fn of(ctx: &Ctx) -> Result<Self, Error> {
        let deps = deps(ctx)?;
        let seams = ctx.services.seams();
        Ok(Self { edge: edge_or_none(&seams), redirect_address: seams.find(), deps })
    }

    fn records(&self, row: &DomainRow) -> Vec<Value> {
        let mut out = vec![json!({ "type": "TXT", "host": format!("{CHALLENGE_PREFIX}.{}", row.host), "value": format!("madops-verify={}", row.challenge) })];
        let target = self.edge.target().flatten().unwrap_or_else(|| self.deps.edge_target.clone());
        let served = row.served();
        if row.redirects() {
            if let Some(address) = &self.redirect_address {
                out.push(json!({ "type": "A", "host": row.host, "value": address.0 }));
            }
            out.push(json!({ "type": "CNAME", "host": served, "value": target }));
        } else {
            out.push(json!({ "type": "CNAME", "host": served, "value": target }));
        }
        if let Some(proof) = self.edge.proof(&served).flatten() {
            out.push(json!({ "type": proof.type_, "host": proof.host, "value": proof.value }));
        }
        out
    }

    fn out(&self, row: &DomainRow) -> Value {
        let notice = match row.root_mode.as_deref() {
            Some("redirect-to-www") if self.redirect_address.is_some() => Some(format!(
                "Your DNS host cannot point the root domain {0} straight at our edge, so visitors to {0} will be redirected to www.{0}, which serves the site.",
                row.host
            )),
            Some("redirect-to-www") => Some(format!(
                "Your DNS host cannot point the root domain {0} straight at our edge, so www.{0} serves the site: at your DNS host, forward {0} to https://www.{0}.",
                row.host
            )),
            Some("flatten") => Some(format!("The root domain {} points straight at our edge through your DNS host's CNAME flattening.", row.host)),
            _ => None,
        };
        json!({
            "id": row.id,
            "projectId": row.project_id,
            "purpose": row.purpose,
            "host": row.host,
            "status": row.status,
            "records": self.records(row),
            "rootMode": row.root_mode,
            "notice": notice,
            "certificate": row.certificate,
        })
    }
}

const SELECT: &str = "SELECT id, project_id, purpose, host, status, challenge, root_mode, certificate, suspended_reason, version::text AS row_version FROM sites_domains";

async fn load(db: &Db, place: &Place, id: &str, lock: bool) -> Result<DomainRow, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?.as_ref().map(DomainRow::from_row).ok_or_else(|| not_found().into())
}

struct Next {
    status: Option<&'static str>,
    certificate: Option<Option<String>>,
    suspended_reason: Option<Option<String>>,
}

async fn save(ctx: &Ctx, db: &Db, place: &Place, row: &DomainRow, next: Next) -> Result<DomainRow, Error> {
    let status = next.status.map_or_else(|| row.status.clone(), str::to_owned);
    let certificate = next.certificate.unwrap_or_else(|| row.certificate.clone());
    let reason = next.suspended_reason.unwrap_or_else(|| row.suspended_reason.clone());
    let updated = one(
        db,
        &format!(
            "UPDATE sites_domains SET status = $4, certificate = $5, suspended_reason = $6, updated_at = $7, deleted_at = CASE WHEN $4 = 'removed' THEN $7::timestamptz END, version = version + 1
       WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"
        ),
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(row.id.as_str()),
            Param::from(status.as_str()),
            certificate.as_deref().map_or(Param::Null, Param::from),
            reason.as_deref().map_or(Param::Null, Param::from),
            Param::from(now_iso(ctx).as_str()),
        ],
    )
    .await?;
    let Some(updated) = updated.as_ref().map(DomainRow::from_row) else { return Err(Error::other(format!("domain {} vanished during the call", row.id))) };
    changed(ctx, DOMAIN_KIND, &row.id, Some((&row.state(), row.row_version)), (&updated.state(), updated.row_version));
    Ok(updated)
}

async fn refuse_held(ctx: &Ctx, all: &Deps, place: &Place, host: &str, served: &str, except: Option<&str>, path: &str) -> Result<(), Error> {
    let principal = &ctx.tenant.principal;
    let user_id = (principal.kind == PrincipalKind::User).then_some(principal.id.as_str());
    let Some(holder) = holder_of(&all.platform, host, served, except, &place.account_id, user_id).await? else { return Ok(()) };
    match holder.name {
        Some(name) if holder.trashed => Err(refuse(&[Problem::new(
            path,
            format!("{name}, a Sub-account in the trash, still holds this domain. Purge {name}, or restore it and remove the domain there."),
        )])),
        _ => Err(refuse(&[Problem::new(path, IN_USE)])),
    }
}

async fn retire_portal_host(db: &Db, row: &DomainRow) -> Result<(), Error> {
    if row.purpose == "portal" {
        db.execute("SELECT public.sites_portal_host_retire($1)", params![&row.id]).await?;
    }
    Ok(())
}

fn edge_refusal(error: EdgeError) -> Error {
    match error {
        EdgeError::Failure(failure) => refuse(&[Problem::new("id", failure.0)]),
        EdgeError::Other(error) => error,
    }
}

fn event(ctx: &Ctx, kind: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default()));
}

async fn shown_site(db: &Db, place: &Place, id: Option<&str>) -> Result<(String, bool), Error> {
    let row = one(
        db,
        "SELECT name, (live IS NOT NULL AND deleted_at IS NULL) AS serves FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3::uuid",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), id.map_or(Param::Null, Param::from)],
    )
    .await?;
    row.map(|r| (r.string("name"), r.bool("serves") == Some(true))).ok_or_else(|| not_found().into())
}

async fn refuse_dark(db: &Db, place: &Place, row: &DomainRow, to: &str) -> Result<(), Error> {
    let (from, answers) = shown_site(db, place, row.project_id.as_deref()).await?;
    let (to, shows) = shown_site(db, place, Some(to)).await?;
    if row.status != "verified" || !answers || shows {
        return Ok(());
    }
    Err(refuse(&[Problem::new("host", format!("{} shows {from} now, and {to} isn't published yet. Publish {to} first, then move the domain, so visitors always find a website.", row.host))]))
}

async fn move_to(ctx: &Ctx, db: &Db, place: &Place, id: &str, project_id: &str) -> Result<DomainRow, Error> {
    let row = load(db, place, id, true).await?;
    if !matches!(row.status.as_str(), "pending" | "verified") {
        return Err(not_found().into());
    }
    if row.project_id.as_deref() == Some(project_id) {
        return Ok(kept(ctx, row));
    }
    let to = require_project(db, place, project_id, &now_iso(ctx), LoadOptions { lock: true, trash: false }).await?;
    check_suspension(db, &to.site_key).await?;
    refuse_dark(db, place, &row, project_id).await?;
    let moved = one(
        db,
        &format!("UPDATE sites_domains SET project_id = $4, updated_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}"),
        params![&place.sub_account_id, &place.account_id, id, project_id, &now_iso(ctx)],
    )
    .await?;
    let Some(moved) = moved.as_ref().map(DomainRow::from_row) else { return Err(Error::other(format!("domain {id} vanished during the call"))) };
    changed(ctx, DOMAIN_KIND, id, Some((&row.state(), row.row_version)), (&moved.state(), moved.row_version));
    Ok(moved)
}

fn challenge_of(seed: &str, account_id: &str) -> String {
    let mark: String = Sha256::digest(format!("{seed}/{account_id}")).iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{seed}{mark}")
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let all = domains.deps.clone();
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or("site").to_owned();
    let project_id = input.get("projectId").and_then(Value::as_str);
    if purpose == "site" && project_id.is_none() {
        return Err(refuse(&[Problem::new("projectId", "Choose the project the domain serves, or connect it to the Client portal (purpose portal).")]));
    }
    if purpose == "portal" && project_id.is_some() {
        return Err(refuse(&[Problem::new("projectId", "A Client portal's domain serves no project: leave the project out.")]));
    }
    let project = match project_id {
        None => None,
        Some(id) => Some(require_project(db, &place, id, &now_iso(&ctx), LoadOptions::default()).await?),
    };
    let given = input["host"].as_str().unwrap_or("");
    let Some(host) = normal_host(given) else { return Err(refuse(&[Problem::new("host", format!("\"{given}\" is not a domain name such as www.example.com."))])) };
    let form_host = crate::url::parse(&all.form_base).map(|u| u.hostname.clone()).unwrap_or_default();
    let reserved = [all.sites_domain.clone(), all.preview_domain.clone(), all.editor_domain.clone(), form_host];
    if all.moved_host(&host).is_some() || reserved.iter().any(|domain| host == *domain || host.ends_with(&format!(".{domain}"))) {
        return Err(refuse(&[Problem::new("host", "This domain is one of ours, so it cannot be connected to a site.")]));
    }
    if one(db, "SELECT 1 AS found FROM identity.host_brand($1)", params![&host]).await?.is_some() {
        return Err(refuse(&[Problem::new("host", "This domain is in use elsewhere, so it cannot be connected here.")]));
    }
    let root_mode = (zone_of(&host) == host).then(|| if input.get("flatten") == Some(&Value::Bool(true)) { "flatten" } else { "redirect-to-www" });
    if purpose == "portal" && root_mode == Some("redirect-to-www") {
        return Err(refuse(&[Problem::new("host", format!("The Client portal answers on {host} itself: use a subdomain such as members.{host}, or a root your DNS host flattens (flatten: true)."))]));
    }
    let served = if root_mode == Some("redirect-to-www") { format!("www.{host}") } else { host.clone() };
    let mine = one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status IN ('pending', 'verified', 'suspended') AND (host = $3 OR (CASE WHEN root_mode = 'redirect-to-www' THEN 'www.' || host ELSE host END) = $4) ORDER BY host = $3 DESC LIMIT 1"),
        params![&place.sub_account_id, &place.account_id, &host, &served],
    )
    .await?
    .as_ref()
    .map(DomainRow::from_row);
    if let Some(mine) = mine {
        let project_of = project.as_ref().map(|p| p.id.clone());
        if mine.host == host && mine.purpose == purpose && mine.project_id == project_of {
            if mine.status != "verified" && mine.certificate.is_none() {
                refuse_held(&ctx, &all, &place, &host, &mine.served(), Some(&mine.id), "host").await?;
            }
            return Ok(kept(&ctx, domains.out(&mine)));
        }
        let moves = mine.purpose == "site" && mine.project_id != project_of && matches!(mine.status.as_str(), "pending" | "verified");
        if let Some(project) = project.as_ref().filter(|_| moves && input.get("move") == Some(&Value::Bool(true))) {
            return Ok(domains.out(&move_to(&ctx, db, &place, &mine.id, &project.id).await?));
        }
        let deleted = one(
            db,
            "SELECT name FROM sites_projects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3::uuid AND deleted_at IS NOT NULL",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), mine.project_id.as_deref().map_or(Param::Null, Param::from)],
        )
        .await?;
        if let Some(deleted) = deleted.filter(|_| mine.status != "suspended") {
            let message = format!("{} is still connected to {}, a deleted Site. Free it to connect it here.", mine.host, deleted.string("name"));
            let refused = ToolError::invalid(message.clone())
                .with_fields(vec![FieldProblem::new("host", message)])
                .with_next(format!("Free it with sites.domains.remove (id {}), then connect it here.", mine.id));
            return Err(ToolError { reason: Some("domain-on-deleted-site".to_owned()), ..refused }.into());
        }
        if mine.host == host && mine.purpose == "portal" {
            return Err(refuse(&[Problem::new("host", format!("{host} is already this Sub-account's Client portal domain: remove it there first."))]));
        }
        if let Some(project) = project.as_ref().filter(|_| moves) {
            refuse_dark(db, &place, &mine, &project.id).await?;
            let (holder, _) = shown_site(db, &place, mine.project_id.as_deref()).await?;
            let message = format!("{} is connected to {holder}. Move it here?", mine.host);
            let refused = ToolError::invalid(message.clone())
                .with_fields(vec![FieldProblem::new("host", message)])
                .with_next("Move it with sites.domains.add and move: true. Don't remove it first: that takes the website off the air.");
            return Err(ToolError { reason: Some("domain-on-another-site".to_owned()), ..refused }.into());
        }
        if mine.host == host {
            return Err(refuse(&[Problem::new("host", format!("{host} is already connected to another of this Sub-account's projects: remove it there first."))]));
        }
        return Err(refuse(&[Problem::new("host", format!("{host} would serve on {served}, which {} already serves on in this Sub-account: remove {} first.", mine.host, mine.host))]));
    }
    refuse_held(&ctx, &all, &place, &host, &served, None, "host").await?;
    let id = new_id();
    let earlier = one(
        db,
        &format!("SELECT challenge FROM sites_domains WHERE sub_account_id = $1 AND account_id = $2 AND host = $3 AND status = 'removed' AND deleted_at > $4::timestamptz - interval '{CHALLENGE_KEPT}' ORDER BY deleted_at DESC, id DESC LIMIT 1"),
        params![&place.sub_account_id, &place.account_id, &host, &now_iso(&ctx)],
    )
    .await?;
    let earlier = earlier.map(|row| row.string("challenge")).filter(|c| c.get(..16).is_some_and(|seed| challenge_of(seed, &place.account_id) == *c));
    let challenge = earlier.unwrap_or_else(|| {
        let mut seed = [0u8; 8];
        rand::rng().fill(&mut seed);
        challenge_of(&seed.iter().map(|b| format!("{b:02x}")).collect::<String>(), &place.account_id)
    });
    db.execute("SAVEPOINT sites_domain_claim", &[]).await?;
    let inserted = db
        .execute(
            "INSERT INTO sites_domains (sub_account_id, account_id, id, project_id, purpose, host, status, challenge, root_mode, created_at, updated_at) VALUES ($1, $2, $3, $4, $9, $5, 'pending', $6, $7, $8, $8)",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id.as_str()),
                project.as_ref().map_or(Param::Null, |p| Param::from(p.id.as_str())),
                Param::from(host.as_str()),
                Param::from(challenge.as_str()),
                root_mode.map_or(Param::Null, Param::from),
                Param::from(now_iso(&ctx).as_str()),
                Param::from(purpose.as_str()),
            ],
        )
        .await;
    match inserted {
        Ok(_) => {
            db.execute("RELEASE SAVEPOINT sites_domain_claim", &[]).await?;
        }
        Err(error) => {
            let error = Error::from(error);
            db.execute("ROLLBACK TO SAVEPOINT sites_domain_claim", &[]).await?;
            if error.pg_code() != Some("23505") {
                return Err(error);
            }
            return Err(refuse(&[Problem::new("host", IN_USE)]));
        }
    }
    let row = load(db, &place, &id, false).await?;
    changed(&ctx, DOMAIN_KIND, &id, None, (&row.state(), 1));
    plan_domain_check(db, &id, ctx.now(), 60_000).await?;
    Ok(domains.out(&row))
}

async fn prove_and_serve(ctx: &Ctx, domains: &Domains, db: &Db, place: &Place, row: &DomainRow) -> Result<DomainRow, Error> {
    let dns = system_dns(&ctx.services.seams())?;
    let mut missing: Vec<String> = Vec::new();
    let wanted = if row.status == "verified" { Vec::new() } else { domains.records(row) };
    let norm = |v: &str| {
        let lowered = js::to_lower(js::trim(v));
        lowered.strip_suffix('.').map(str::to_owned).unwrap_or(lowered)
    };
    for record in &wanted {
        let kind = record["type"].as_str().unwrap_or("");
        let host = record["host"].as_str().unwrap_or("");
        let value = record["value"].as_str().unwrap_or("");
        let type_ = match kind {
            "TXT" => DnsRecord::Txt,
            "CNAME" => DnsRecord::Cname,
            _ => DnsRecord::A,
        };
        let seen = async |host: &str, value: &str| dns.resolve(type_, host).await.map(|found| found.iter().any(|f| norm(f) == norm(value)));
        let challenge = type_ == DnsRecord::Txt && host == format!("{CHALLENGE_PREFIX}.{}", row.host);
        let present = seen(host, value).await? || (challenge && seen(&format!("_mados-challenge.{}", row.host), &format!("mados-verify={}", row.challenge)).await?);
        if !present {
            missing.push(format!("the {kind} record at {host} ({value})"));
        }
    }
    if !missing.is_empty() {
        return Err(refuse(&[Problem::new("id", format!("{} is not verified yet: add {} at your DNS host, then verify again.", row.host, missing.join(" and ")))]));
    }
    let site = row.served();
    let mut keys = vec![row.host.clone()];
    if site != row.host {
        keys.push(site.clone());
    }
    keys.sort_by(|a, b| js::cmp16(a, b));
    for key in &keys {
        db.execute("SELECT pg_advisory_xact_lock(hashtextextended('sites-domain:' || $1, 0))", params![key]).await?;
    }
    refuse_held(ctx, &domains.deps, place, &row.host, &site, Some(&row.id), "id").await?;
    let bound = domains.edge.bind(&site).await.map_err(edge_refusal)?;
    let certificate = serde_json::to_value(bound.certificate).ok().and_then(|v| v.as_str().map(str::to_owned));
    if row.status == "verified" && row.certificate == certificate {
        return Ok(kept(ctx, row.clone()));
    }
    if row.purpose == "site" {
        let routes = routing(&domains.deps.platform);
        routes.set(&site, Some(Mode::Site));
        if row.redirects() {
            routes.set(&row.host, Some(Mode::Redirect));
        }
    }
    let notice = if let Some(id) = &row.project_id
        && row.status != "verified"
        && row.purpose == "site"
    {
        let project = require_project(db, place, id, &now_iso(ctx), LoadOptions { lock: true, trash: false }).await?;
        (!project.live.is_null()).then(|| json!({"address":format!("https://{}/",row.served()), "publisher":project.live["publishedBy"], "signals":project.live.get("signals").cloned().unwrap_or(json!([])), "reason":"New verified domain"}))
    } else {
        None
    };
    if row.status != "verified" {
        event(ctx, "sites.domain.verified", json!({ "domainId": row.id, "host": row.host, "projectId": row.project_id, "purpose": row.purpose, "operatorSite":notice }));
    }
    save(ctx, db, place, row, Next { status: Some("verified"), certificate: Some(certificate), suspended_reason: None }).await
}

async fn verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, input["id"].as_str().unwrap_or(""), true).await?;
    if row.status == "removed" {
        return Err(not_found().into());
    }
    if row.status == "verified" && row.certificate.as_deref() == Some("issued") {
        return Ok(kept(&ctx, domains.out(&row)));
    }
    if row.status == "suspended" {
        return Err(refuse(&[Problem::new("id", format!("{} is suspended after an abuse report; Needs attention says why.", row.host))]));
    }
    let served = prove_and_serve(&ctx, &domains, db, &place, &row).await?;
    if served.certificate.as_deref() != Some("issued") {
        plan_domain_check(db, &served.id, ctx.now(), 600_000).await?;
    }
    Ok(domains.out(&served))
}

async fn check_upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(id) = input["recordId"].as_str() else { return Ok(kept(&ctx, json!({"waiting":false}))) };
    if !take_due(db, input["eventId"].as_str().unwrap_or("")).await? {
        return Ok(kept(&ctx, json!({"waiting":false})));
    }
    let found = one(db, &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3
        AND updated_at > $4::timestamptz - interval '{CHECKED_FOR}'
        AND (status = 'pending' OR (status = 'verified' AND certificate = 'pending'))
        AND (purpose = 'portal' OR EXISTS (SELECT 1 FROM sites_projects p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = sites_domains.project_id AND p.deleted_at IS NULL)) FOR UPDATE"),
        params![&place.sub_account_id, &place.account_id, id, &now_iso(&ctx)]).await?;
    let Some(row) = found.as_ref().map(DomainRow::from_row) else { return Ok(kept(&ctx, json!({"waiting":false}))) };
    let waiting = match prove_and_serve(&ctx, &domains, db, &place, &row).await {
        Ok(served) => served.certificate.as_deref() != Some("issued"),
        Err(error) if error.as_tool().is_some_and(|t| t.code == ErrorCode::InvalidInput) => true,
        Err(error) => return Err(error),
    };
    if waiting {
        plan_domain_check(db, id, ctx.now(), 600_000).await?;
    }
    let answer = json!({ "waiting": waiting });
    Ok(if ctx.activity.recorded() { answer } else { kept(&ctx, answer) })
}

async fn recheck(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let held = rows(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status = 'pending' AND held_since IS NOT NULL
          ORDER BY rechecked_at NULLS FIRST, id LIMIT {RECHECK_BATCH} FOR UPDATE SKIP LOCKED"),
        params![&place.sub_account_id, &place.account_id],
    )
    .await?;
    let mut served = 0i64;
    for found in &held {
        let row = DomainRow::from_row(found);
        match prove_and_serve(&ctx, &domains, db, &place, &row).await {
            Ok(_) => {
                db.execute("UPDATE sites_domains SET held_since = NULL, rechecked_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &row.id]).await?;
                served += 1;
            }
            Err(error) if error.as_tool().is_some_and(|t| t.code == ErrorCode::InvalidInput) => {
                db.execute("UPDATE sites_domains SET rechecked_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &row.id]).await?;
            }
            Err(error) => return Err(error),
        }
    }
    let result = json!({ "served": served, "waiting": held.len() as i64 - served });
    Ok(if served == 0 { kept(&ctx, result) } else { result })
}

fn suspended_key(id: &str) -> String {
    format!("site-domain-suspended:{id}")
}

fn hosts_of(row: &DomainRow) -> Vec<String> {
    let site = row.served();
    if site == row.host { vec![row.host.clone()] } else { vec![row.host.clone(), site] }
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, input["id"].as_str().unwrap_or(""), true).await?;
    if row.status == "removed" {
        return Ok(kept(&ctx, domains.out(&row)));
    }
    Ok(domains.out(&give_up(&ctx, &domains, db, &place, &row).await?))
}

async fn give_up(ctx: &Ctx, domains: &Domains, db: &Db, place: &Place, row: &DomainRow) -> Result<DomainRow, Error> {
    let site = row.served();
    if row.bound_at_edge() {
        if row.purpose == "portal" || one(db, "SELECT 1 AS found FROM identity.host_brand($1)", params![&site]).await?.is_none() {
            domains.edge.unbind(&site).await.map_err(edge_refusal)?;
        }
        let routes = routing(&domains.deps.platform);
        routes.set(&site, None);
        routes.set(&row.host, None);
    }
    event(ctx, "sites.domain.removed", json!({ "domainId": row.id, "host": row.host, "hosts": hosts_of(row), "attentionResolved": suspended_key(&row.id) }));
    let removed = save(ctx, db, place, row, Next { status: Some("removed"), certificate: Some(None), suspended_reason: None }).await?;
    retire_portal_host(db, &removed).await?;
    Ok(removed)
}

async fn release(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND purpose = 'site' AND status IN ('pending', 'verified')
          AND EXISTS (SELECT 1 FROM sites_projects p WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = sites_domains.project_id AND p.purged_at IS NOT NULL) ORDER BY id FOR UPDATE"),
        params![&place.sub_account_id, &place.account_id],
    )
    .await?;
    for row in &found {
        give_up(&ctx, &domains, db, &place, &DomainRow::from_row(row)).await?;
    }
    let answer = json!({ "released": found.len() });
    Ok(if found.is_empty() { kept(&ctx, answer) } else { answer })
}

async fn suspend(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = input.get("host").and_then(Value::as_str);
    let host = given.and_then(normal_host);
    let id = input.get("id").and_then(Value::as_str);
    if given.is_none() && id.is_none() {
        return Err(refuse(&[Problem::new("host", "Name the hostname to suspend.")]));
    }
    let found = match (id, &host) {
        (Some(id), _) => one(db, &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status <> 'removed' FOR UPDATE"), params![&place.sub_account_id, &place.account_id, id]).await?,
        (None, None) => None,
        (None, Some(host)) => {
            one(
                db,
                &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND (host = $3 OR (root_mode = 'redirect-to-www' AND 'www.' || host = $3)) AND status IN ('verified', 'suspended', 'pending') FOR UPDATE"),
                params![&place.sub_account_id, &place.account_id, host],
            )
            .await?
        }
    };
    let Some(row) = found.as_ref().map(DomainRow::from_row) else { return Err(not_found().into()) };
    if row.status == "suspended" {
        return Ok(kept(&ctx, domains.out(&row)));
    }
    let site = row.served();
    if row.bound_at_edge() {
        domains.edge.suspend(&site, true).await.map_err(edge_refusal)?;
        let routes = routing(&domains.deps.platform);
        routes.set(&site, None);
        routes.set(&row.host, None);
    }
    let reason = input["reason"].as_str().unwrap_or("").to_owned();
    event(
        &ctx,
        "sites.domain.suspended",
        json!({
            "domainId": row.id,
            "host": row.host,
            "reason": reason,
            "attention": {
                "key": suspended_key(&row.id),
                "kind": "site-domain",
                "title": format!("{} is suspended", row.host),
                "detail": format!("We suspended it after an abuse report: {reason}. Your other domains keep working."),
                "fix": { "label": "Contact support", "tool": null, "input": null, "url": null },
                "about": { "kind": DOMAIN_KIND, "id": row.id },
                "right": { "module": MODULE, "action": "manage-settings" },
            },
        }),
    );
    let suspended = save(&ctx, db, &place, &row, Next { status: Some("suspended"), certificate: None, suspended_reason: Some(Some(reason)) }).await?;
    retire_portal_host(db, &suspended).await?;
    Ok(domains.out(&suspended))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let row = load(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or(""), false).await?;
    if row.status == "removed" {
        return Err(not_found().into());
    }
    Ok(domains.out(&row))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let domains = Domains::of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'removed' AND ($3::uuid IS NULL OR project_id = $3) AND ($4::text IS NULL OR purpose = $4) ORDER BY created_at, id LIMIT 500"),
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            input.get("projectId").and_then(Value::as_str).map_or(Param::Null, Param::from),
            input.get("purpose").and_then(Value::as_str).map_or(Param::Null, Param::from),
        ],
    )
    .await?;
    let out: Vec<Value> = found.iter().map(|r| domains.out(&DomainRow::from_row(r))).collect();
    Ok(json!({ "domains": out }))
}

static RECHECK_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "For the platform's timers only: checks again, at their DNS host, this Sub-account's domains a restore held (up to {RECHECK_BATCH} a run, the longest unchecked first), and serves each whose records are there again, as sites.domains.verify does; one whose records are not there yet is checked again on the next run."
    )
});

pub fn tools() -> Vec<Tool> {
    let manage = || Permission { module: MODULE, action: RoleAction::ManageSettings };
    vec![
        record_tool(Tool {
            name: "sites.domains.add",
            title: "Connect a custom domain",
            description: "Connects a domain or subdomain to a project, or (purpose: 'portal', no project) to the Client Portal as its own domain such as members.example.com, and answers the records to add at its DNS host: a TXT record proving ownership and a CNAME to our edge. A root domain (example.com) points straight at the edge where the DNS host can flatten a CNAME (flatten: true); otherwise its address record points at the redirect service, which sends visitors to www, and the notice says so (a portal's domain must be flattened or a subdomain). The records are checked by themselves for a week, every ten minutes; sites.domains.verify checks them now. Nothing is bound before they are there: while the status is pending, no website answers on the domain, so say which records are still to add. A domain connected to another Site of this Sub-account is refused by name; with move: true it moves in one step, still verified and with its certificate, and visitors see the new Site at once (publish that Site first). A domain another Sub-account has verified is refused; when its holder is in the trash, which still holds it until its purge, the refusal says so. A deleted project of this Sub-account keeps its domain until it is purged, 90 days on: the refusal names it, and sites.domains.remove frees the domain at once. Another Sub-account's claim that was never verified holds nothing: whichever claim verifies first holds the domain.",
            input: z::object([
                ("projectId", ID.clone().optional()),
                ("host", domain_host()),
                ("flatten", z::boolean().optional()),
                ("purpose", z::enumeration(&["site", "portal"]).optional()),
                ("move", z::boolean().optional().describe("true takes the domain over from the Site of this Sub-account it is connected to now.")),
            ]),
            output: domain_schema(),
            tables: vec!["sites_domains", "engine.scheduled_event"],
            action_class: ActionClass::Reversible,
            permission: manage(),
            examples: vec![json!({ "projectId": EXAMPLE_ID, "host": "www.acmehome.example" }), json!({ "purpose": "portal", "host": "members.acmehome.example" })],
            handler: handler(add),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.verify",
            title: "Verify a custom domain",
            description: "Checks the records sites.domains.add showed at the DNS host and, when they are there, binds the host at the edge, which issues its certificate, and serves the project on it (a Client Portal's domain: the portal's sign-in and Members' pages, within a minute). A missing record is named; nothing is bound until every record is there.",
            input: z::object([("id", ID.clone())]),
            output: domain_schema(),
            tables: vec!["sites_domains", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Remove the domain with sites.domains.remove."),
            permission: manage(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(verify),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.remove",
            title: "Remove a custom domain",
            description: "Disconnects a domain: the site and any sign-in on it stop answering on it together, and it can be connected again elsewhere. To put another Site on the domain, don't remove it: sites.domains.add with move: true keeps it answering.",
            input: z::object([("id", ID.clone())]),
            output: domain_schema(),
            tables: vec!["sites_domains"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Connect the domain again with sites.domains.add."),
            ends_access: Some(("journaled", "sites.domain.removed")),
            permission: manage(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.release",
            title: "Give back the domains of purged projects",
            description: "The platform's own job: once projects are purged from the Sites trash, disconnects the domains they still held, so each can be connected again elsewhere. A suspended domain stays suspended.",
            input: event_job_input(),
            output: z::object([("released", z::number().int().nonnegative())]),
            tables: vec!["sites_domains"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Connect the domain again with sites.domains.add."),
            ends_access: Some(("journaled", "sites.domain.removed")),
            principals: vec![PrincipalKind::System],
            permission: manage(),
            on_events: vec![EMPTIED],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": EMPTIED, "recordKind": null, "recordId": null })],
            handler: handler(release),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.suspend",
            title: "Suspend a hostname",
            description: "Operators only: suspends one hostname after an abuse report, such as phishing: it stops serving at once while every other hostname keeps working, and Needs attention tells the Sub-account why. The Operator works in the Sub-account with the customer's approval to change it; no User suspends a hostname.",
            input: z::object([("host", z::string().min(1).max(253).optional()), ("id", ID.clone().optional()), ("reason", z::string().trim().min(1).max(1000))]),
            output: domain_schema(),
            tables: vec!["sites_domains"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An Operator lifts a suspension once the report is resolved."),
            ends_access: Some(("journaled", "sites.domain.suspended")),
            principals: vec![PrincipalKind::Operator],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "host": "www.acmehome.example", "reason": "Phishing report" }), json!({ "id": EXAMPLE_ID, "reason": "Phishing report" })],
            handler: handler(suspend),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.get",
            title: "Read a custom domain",
            description: "A custom domain: its project, status (pending, verified or suspended; a removed one reads as missing), the records to add at its DNS host, how a root domain is served, and its certificate.",
            input: z::object([("id", ID.clone())]),
            output: domain_schema(),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.domains.list",
            title: "List custom domains",
            description: "The Sub-account's custom domains, or one project's, or those of one purpose (a site's, or the Client Portal's own), oldest first: each with its project, purpose, status (pending, verified or suspended), the records to add at its DNS host and its certificate. Removed ones are not listed.",
            input: z::object([("projectId", ID.clone().optional()), ("purpose", z::enumeration(&["site", "portal"]).optional())]),
            output: z::object([("domains", z::array(domain_schema()))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({}), json!({ "projectId": EXAMPLE_ID })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: RECHECK_TOOL,
            title: "Check held domains again",
            description: RECHECK_DESCRIPTION.as_str(),
            input: due_event(),
            output: z::object([("served", z::number().int().nonnegative()), ("waiting", z::number().int().nonnegative())]),
            tables: vec!["sites_domains"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Remove the domain with sites.domains.remove."),
            permission: manage(),
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "sites.domains-recheck", "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
            handler: handler(recheck),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: CHECK_UPLOAD,
            title: "Check a Site upload domain",
            description: "Check DNS for a domain connected to a Site or the Client Portal, every ten minutes until its certificate is issued, for a week at most.",
            input: due_event(),
            output: z::object([("waiting", z::boolean())]),
            tables: vec!["sites_domains", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Remove the domain with sites.domains.remove."),
            permission: manage(),
            principals: vec![PrincipalKind::System],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "sites.domain-check", "recordKind": DOMAIN_KIND, "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
            handler: handler(check_upload),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools()).at_start("sites.domains", |platform| async move {
        let address = platform.env("MADOS_REDIRECT_ADDRESS").filter(|v| !v.is_empty()).map(str::to_owned);
        #[cfg(feature = "harness")]
        let address = match madops_base::harness::bridge(&platform.seams) {
            Some(bridge) => madops_base::harness::bridged(bridge.as_ref(), "fakes/edge/redirectAddress", &json!({})).await?,
            None => address,
        };
        if let Some(address) = address {
            platform.seams.put(Arc::new(RedirectAddress(address)));
        }
        Ok(())
    })
}
