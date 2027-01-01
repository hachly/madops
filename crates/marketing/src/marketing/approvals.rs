// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::{app_link, fix_page};
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::record::access::{user_access, user_in_sub_account};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, forbidden, invalid, may_do, not_found, place_of, place_zone, record_tool};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::seams::engine::{DispatchSender, DueEvent, due_event, scheduled_by, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z;
use madops_base::shared::wall_clock::date_of;
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::{ad_to_approve, ad_to_approve_schema, counted, drop_changes};
use crate::marketing::ads::common::ad_row;
use crate::marketing::approval_state::{
    APPROVAL, ask_as, by_version, campaign_words, file_request, kind_words, last_decided, link_out, links_of, locked_campaign_series, overdue_attention, page_kind, review_link, sends_same, series_followers, series_request,
    share_review_attention, tell_approvers, waiting_request,
};
use crate::marketing::calendar::item_out;
use crate::marketing::common::{CAMPAIGN, MARKETING, SCHEDULE_TOOL, SocialNets, accounts_here, approval_state, campaign_status, check_post, content_of, instant, kept_sender, live_campaign, networks_of, stored_media, version_for};
use crate::marketing::email_campaigns::{TEMPLATE_RENDER, email_shown, jobs_of, unsent_again};
use crate::marketing::email_sends::unschedule;
use crate::marketing::dispatch::change_post;
use crate::marketing::post_values::{filled_post, filled_problems};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, log_change, number, obj, principal_of, row_of, same_stored, sha256_hex, str_list, text};
use madops_base::record::place_params;

pub static REVIEW_LINK: ObjectKind = ObjectKind::new(
    "campaign-review-link",
    "campaign_review_links",
    &["campaign_id", "email", "status", "expires_at", "created_by", "content_version", "approval_request_id"],
    Remove::Values(r#"{"status":"revoked"}"#),
);

pub const LINK_TOKEN: &str = "marketing.campaign-review";
const LINK_SECRET: &str = "marketing.review-link";
const EMAIL_SCHEDULE: &str = "email-campaigns.schedule";
const LINK_DAYS: i64 = 7;
const EXPIRED_GRACE_DAYS: i64 = 30;
const DAY: i64 = 86_400_000;
const NOT_GONE: [&str; 4] = ["draft", "scheduled", "waiting-approval", "failed"];

fn normal_email(email: &str) -> String {
    madops_base::z::js_trim(email).to_lowercase()
}

fn or_null(v: &Value) -> Value {
    if v.is_null() { Value::Null } else { v.clone() }
}

async fn approval_out(ctx: &Ctx, db: &Db, place: &Place, request: &Row, campaign: &Row) -> Result<Value, Error> {
    let now = ctx.now();
    let links: Vec<Value> = links_of(db, place, &id_of(campaign)).await?.iter().map(|l| link_out(l, now)).collect();
    Ok(json!({
        "id": id_of(request),
        "requestId": id_of(request),
        "campaignId": id_of(campaign),
        "status": field(request, "status"),
        "contentVersion": js_number_value(number(field(request, "content_version"))),
        "approverIds": if field(request, "approver_ids").is_null() { json!([]) } else { field(request, "approver_ids").clone() },
        "message": text(field(request, "message")),
        "requestedBy": madops_base::z::value_string(field(request, "requested_by")),
        "requestedAt": iso_or_null(field(request, "requested_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "decidedBy": or_null(field(request, "decided_by")),
        "decider": or_null(field(request, "decider")),
        "decidedAt": iso_or_null(field(request, "decided_at")),
        "comment": or_null(field(request, "comment")),
        "reviewLinks": links,
        "campaign": item_out(campaign),
    }))
}

async fn link_url(ctx: &Ctx, token: &str) -> Result<String, Error> {
    let host = match ctx.tools().call("brands.theme.get", json!({})).await? {
        CallResult::Ok { data, .. } => data.get("appHost").cloned().unwrap_or(Value::Null),
        CallResult::Err(_) => Value::Null,
    };
    let host = match host {
        Value::String(h) if !h.is_empty() => h,
        _ => "review.invalid".to_owned(),
    };
    app_link(&host, &format!("/campaign-review/{token}"))
}

fn link_shows_version(link: &Row, campaign: &Row, request: Option<&Row>) -> bool {
    if !by_version(campaign) {
        return true;
    }
    let email = field(campaign, "type").as_str() == Some("email");
    if let Some(request) = request
        && madops_base::js::truthy(field(request, "client_review_email"))
    {
        return field(link, "approval_request_id").as_str() == Some(id_of(request).as_str())
            && field(link, "email") == field(request, "client_review_email")
            && (email || field(link, "content_version") == field(campaign, "content_version"));
    }
    if let Some(request) = request
        && field(link, "approval_request_id").as_str() == Some(id_of(request).as_str())
    {
        return true;
    }
    if !email && !field(link, "content_version").is_null() && field(link, "content_version") != field(campaign, "content_version") {
        return false;
    }
    let request_id = match request {
        Some(r) => json!(id_of(r)),
        None => field(campaign, "approved_request_id").clone(),
    };
    !madops_base::js::truthy(&request_id) || field(link, "approval_request_id").is_null() || &request_id == field(link, "approval_request_id")
}

fn link_outdated() -> ToolError {
    invalid("contentVersion", "This changed after the review link was sent. A new link shows it as it is now.")
}

async fn request_for_sharing(db: &Db, place: &Place, campaign: &Row) -> Result<Option<Row>, Error> {
    if let Some(own) = waiting_request(db, place, &id_of(campaign), true).await? {
        return Ok(Some(own));
    }
    let shared = series_request(db, place, campaign, true).await?;
    Ok(shared.filter(|s| madops_base::js::truthy(field(s, "client_review_email"))))
}

async fn link_by_token(db: &Db, place: &Place, token: &str, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(sha256_hex(token)));
    let sql = format!("SELECT * FROM campaign_review_links WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 {}", if lock { "FOR UPDATE" } else { "" });
    let row = db.query(&sql, &params).await?.first().map(row_of);
    Ok(row.filter(|r| field(r, "status").as_str() == Some("active")))
}

async fn refuse_expired(db: &Db, place: &Place, row: &Row, now: i64) -> Result<(), Error> {
    let end = field(row, "expires_at").as_str().and_then(madops_base::js::date_parse);
    let Some(end) = end else { return Err(Error::other("Invalid time value")) };
    if end > now {
        return Ok(());
    }
    let day = date_of(end, &place_zone(db, place).await?).into_string();
    Err(forbidden(format!("This review link expired on {day}. Ask whoever sent it for a new one."), None).into())
}

fn release_right(campaign: &Row) -> RoleAction {
    if field(campaign, "type").as_str() == Some("email") { RoleAction::Send } else { RoleAction::Publish }
}

async fn approvers_ok(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row, ids: &[String]) -> Result<Vec<String>, Error> {
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    for (i, id) in ids.iter().enumerate() {
        if ctx.tenant.principal.kind == PrincipalKind::User && ctx.tenant.principal.id == *id {
            return Err(invalid(&format!("approverIds.{i}"), "Choose someone else: you cannot approve what you send for approval yourself.").into());
        }
        let user = user_in_sub_account(db, place, id).await?;
        let access = if user.ok { user_access(db, place, id).await? } else { None };
        let Some(access) = access else { return Err(invalid(&format!("approverIds.{i}"), "There is no such User in this Sub-account.").into()) };
        if !access.may(MARKETING, RoleAction::View) {
            return Err(invalid(&format!("approverIds.{i}"), format!("{} cannot see this Campaign: their Role has no view in Marketing, so they cannot approve it.", user.name)).into());
        }
        if !access.may(MARKETING, release_right(campaign)) {
            return Err(invalid(&format!("approverIds.{i}"), format!("{} cannot approve this {}: their Role may not {} one.", user.name, kind_words(campaign), release_right(campaign).as_str())).into());
        }
    }
    Ok(unique)
}

async fn approvable(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, campaign: &Row) -> Result<(), Error> {
    if field(campaign, "outside").as_bool() == Some(true) {
        return Err(invalid("id", "Posts made directly on the network went out already; there is nothing to approve.").into());
    }
    if matches!(field(campaign, "type").as_str(), Some("ad" | "email")) && field(campaign, "approval").as_str() == Some("requested") {
        return Ok(());
    }
    if !NOT_GONE.contains(&madops_base::z::value_string(field(campaign, "status")).as_str()) {
        return Err(invalid("id", "This Campaign went out already; there is nothing to approve.").into());
    }
    if field(campaign, "type").as_str() != Some("social") {
        return Ok(());
    }
    let accounts = accounts_here(db, place, &str_list(field(campaign, "account_ids"))).await?;
    if accounts.is_empty() {
        return Err(invalid("id", "Choose at least one social account before sending the post for approval.").into());
    }
    let problems = filled_problems(ctx, &content_of(campaign), &accounts, nets).await?;
    if !problems.is_empty() {
        let message_of = |p: &Value| text(p.get("message").unwrap_or(&Value::Null));
        let words: Vec<String> = problems.iter().map(message_of).collect();
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("Fix the post before sending it for approval: {}", words.join(" ")))
            .with_fields(problems.iter().map(|p| FieldProblem::new(text(p.get("path").unwrap_or(&Value::Null)), message_of(p))).collect())
            .into());
    }
    Ok(())
}

pub async fn mark_requested(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row) -> Result<Row, Error> {
    let mut values = obj(vec![("approval", json!("requested")), ("approval_comment", Value::Null)]);
    let status = field(campaign, "status").as_str() == Some("scheduled");
    let email = field(campaign, "type").as_str() == Some("email");
    if email && !jobs_of(campaign).is_empty() {
        if unschedule(ctx, db, place, campaign).await?.is_some() {
            values.insert("scheduled_at".into(), Value::Null);
        }
        values.insert("status".into(), json!("draft"));
    } else if email && field(campaign, "status").as_str() == Some("failed") {
        values.insert("status".into(), json!("draft"));
    } else if status {
        values.insert("status".into(), json!("waiting-approval"));
    }
    Ok(change_post(ctx, db, place, campaign, &values).await?.0)
}

async fn approval_request(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let before = counted(&ctx, db, &place, unsent_again(&ctx, db, &place, live_campaign(db, &place, &text(&input["id"]), true, None).await?).await?).await?;
    let approver_ids = approvers_ok(&ctx, db, &place, &before, &str_list(&input["approverIds"])).await?;
    approvable(&ctx, db, &place, &nets, &before).await?;
    let open = request_for_sharing(db, &place, &before).await?;
    if open.is_none() && field(&before, "approval").as_str() == Some("approved") && number(field(&before, "approved_version")) == number(field(&before, "content_version")) {
        if let Some(last) = last_decided(db, &place, &id_of(&before)).await? {
            return Ok(kept(&ctx, approval_out(&ctx, db, &place, &last, &before).await?));
        }
    }
    if let Some(open) = open {
        let had = str_list(field(&open, "approver_ids"));
        let added: Vec<String> = approver_ids.iter().filter(|id| !had.contains(id)).cloned().collect();
        let mut values = Map::new();
        if !added.is_empty() {
            values.insert("approver_ids".into(), json!(had.iter().chain(added.iter()).collect::<Vec<_>>()));
        }
        if let Some(message) = input.get("message").and_then(Value::as_str)
            && message != text(field(&open, "message"))
        {
            values.insert("message".into(), json!(message));
        }
        if number(field(&open, "content_version")) != number(field(&before, "content_version")) {
            values.insert("content_version".into(), js_number_value(number(field(&before, "content_version"))));
        }
        let (row, changed) = change_row(&ctx, db, &place, &APPROVAL, &open, &values, false).await?;
        let same = field(&before, "approval").as_str() == Some("requested");
        let campaign = if same { before.clone() } else { mark_requested(&ctx, db, &place, &before).await? };
        if !changed && same {
            return Ok(kept(&ctx, approval_out(&ctx, db, &place, &row, &campaign).await?));
        }
        if !added.is_empty() {
            tell_approvers(&ctx, &campaign, &id_of(&row), &added);
        }
        return approval_out(&ctx, db, &place, &row, &campaign).await;
    }
    let campaign = mark_requested(&ctx, db, &place, &before).await?;
    let message = input.get("message").and_then(Value::as_str).unwrap_or_default();
    let row = file_request(&ctx, db, &place, &campaign, &approver_ids, message, scheduled_by(&ctx.tenant, SCHEDULE_TOOL), None).await?;
    approval_out(&ctx, db, &place, &row, &campaign).await
}

async fn review_links_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let now = ctx.now();
    let before = counted(&ctx, db, &place, unsent_again(&ctx, db, &place, live_campaign(db, &place, &text(&input["id"]), true, None).await?).await?).await?;
    approvable(&ctx, db, &place, &nets, &before).await?;
    let email = normal_email(&text(&input["email"]));
    let open = request_for_sharing(db, &place, &before).await?;
    let version = if by_version(&before) { Some(number(field(&before, "content_version"))) } else { None };
    if let Some(client) = open.as_ref().and_then(|o| field(o, "client_review_email").as_str().filter(|c| !c.is_empty()))
        && email != client
    {
        return Err(invalid("email", "Share this revised version with the client who approved the previous version.").into());
    }
    let live = links_of(db, &place, &id_of(&before)).await?.into_iter().find(|l| {
        field(l, "email").as_str() == Some(email.as_str())
            && field(l, "status").as_str() == Some("active")
            && field(l, "expires_at").as_str().and_then(madops_base::js::date_parse).is_some_and(|at| at > now)
            && (version.is_none() || open.as_ref().is_some_and(|o| link_shows_version(l, &before, Some(o))))
    });
    if let (Some(live), Some(_)) = (&live, &open)
        && let Some(token) = secrets::get(db, &text(field(live, "link_secret_id")), LINK_SECRET).await?
    {
        return Ok(kept(
            &ctx,
            json!({ "id": id_of(live), "campaignId": id_of(&before), "email": email, "url": link_url(&ctx, &token).await?, "expiresAt": link_out(live, now)["expiresAt"] }),
        ));
    }
    let campaign = if field(&before, "approval").as_str() == Some("requested") { before.clone() } else { mark_requested(&ctx, db, &place, &before).await? };
    let request = match &open {
        Some(open) => open.clone(),
        None => file_request(&ctx, db, &place, &campaign, &[], "", scheduled_by(&ctx.tenant, SCHEDULE_TOOL), None).await?,
    };
    let mut token = match &live {
        Some(live) => secrets::get(db, &text(field(live, "link_secret_id")), LINK_SECRET).await?,
        None => None,
    };
    let mut link = live.clone();
    if link.is_none() || token.is_none() {
        let expires_at = now + LINK_DAYS * DAY;
        let made = add_public_token(db, &NewPublicToken { kind: LINK_TOKEN.into(), value: None, expires_at: Some(now + (LINK_DAYS + EXPIRED_GRACE_DAYS) * DAY), plain: false }).await?;
        let secret_id = secrets::put(db, PutSecret { purpose: LINK_SECRET.into(), value: made.clone(), sub_account_id: None }).await?;
        let row = insert_row(
            db,
            &place,
            &REVIEW_LINK,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("campaign_id", json!(id_of(&campaign))),
                ("content_version", version.map_or(Value::Null, js_number_value)),
                ("approval_request_id", if version.is_none() { Value::Null } else { json!(id_of(&request)) }),
                ("email", json!(email)),
                ("link_sha256", json!(sha256_hex(&made))),
                ("link_secret_id", json!(secret_id)),
                ("status", json!("active")),
                ("expires_at", json!(madops_base::json::iso_ms(expires_at))),
                ("created_by", json!(principal_of(&ctx))),
            ]),
        )
        .await?;
        log_change(&ctx, &REVIEW_LINK, None, &row);
        link = Some(row);
        token = Some(made);
    }
    let link = link.unwrap_or_default();
    let token = token.unwrap_or_default();
    let mut data = obj(vec![("campaignId", json!(id_of(&campaign))), ("linkId", json!(id_of(&link))), ("email", json!(email))]);
    if open.as_ref().is_some_and(|o| madops_base::js::truthy(field(o, "client_review_email"))) {
        data.insert("attentionResolved".into(), json!(share_review_attention(&id_of(&campaign))));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.campaign.review-link-made", data));
    Ok(json!({ "id": id_of(&link), "campaignId": id_of(&campaign), "email": email, "url": link_url(&ctx, &token).await?, "expiresAt": link_out(&link, now)["expiresAt"] }))
}

async fn review_links_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["id"])));
    let before = db.query("SELECT * FROM campaign_review_links WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of);
    let Some(before) = before else { return Err(not_found().into()) };
    live_campaign(db, &place, &madops_base::z::value_string(field(&before, "campaign_id")), false, None).await?;
    let (row, changed) = change_row(&ctx, db, &place, &REVIEW_LINK, &before, &obj(vec![("status", json!("revoked"))]), false).await?;
    if changed {
        ctx.activity.event(BusinessEventInput::new(
            "marketing.campaign.review-link-revoked",
            obj(vec![("campaignId", json!(madops_base::z::value_string(field(&row, "campaign_id")))), ("linkId", json!(id_of(&row)))]),
        ));
    }
    let out = link_out(&row, ctx.now());
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn review_links_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let Some(link) = link_by_token(db, &place, &text(&input["link"]), false).await? else { return Err(not_found().into()) };
    refuse_expired(db, &place, &link, ctx.now()).await?;
    let campaign = counted(&ctx, db, &place, live_campaign(db, &place, &madops_base::z::value_string(field(&link, "campaign_id")), false, None).await?).await?;
    let open = match waiting_request(db, &place, &id_of(&campaign), false).await? {
        Some(o) => Some(o),
        None => series_request(db, &place, &campaign, false).await?,
    };
    if !link_shows_version(&link, &campaign, open.as_ref()) {
        return Err(link_outdated().into());
    }
    let accounts = if field(&campaign, "type").as_str() == Some("social") { accounts_here(db, &place, &str_list(field(&campaign, "account_ids"))).await? } else { Vec::new() };
    let content = content_of(&campaign);
    let mut email = Value::Null;
    if field(&campaign, "type").as_str() == Some("email") {
        let ([a, b], _) = email_shown(&ctx, &campaign).await?;
        let mut a = a.ok_or_else(not_found)?;
        a["variantB"] = b.unwrap_or(Value::Null);
        email = a;
    }
    let mut versions = Vec::new();
    for a in &accounts {
        let network = madops_base::z::value_string(field(a, "network"));
        let net = nets.get(&network).await?;
        let takes = net.as_ref().and_then(|n| n.fact("rules").get("firstComment").and_then(Value::as_bool)).unwrap_or(false);
        let v = version_for(&content, &id_of(a), takes);
        versions.push(json!({
            "accountId": id_of(a),
            "network": network,
            "networkLabel": net.as_ref().map_or_else(|| network.clone(), |n| n.label()),
            "name": madops_base::z::value_string(field(a, "name")),
            "text": v["text"],
            "media": v["media"],
            "firstComment": v["firstComment"],
            "link": v["link"],
            "options": v.get("options").filter(|o| !o.is_null()).cloned().unwrap_or_else(|| json!({})),
        }));
    }
    Ok(json!({
        "email": madops_base::z::value_string(field(&link, "email")),
        "expiresAt": link_out(&link, ctx.now())["expiresAt"],
        "campaign": {
            "id": id_of(&campaign),
            "type": madops_base::z::value_string(field(&campaign, "type")),
            "name": text(field(&campaign, "name")),
            "status": field(&campaign, "status"),
            "scheduledAt": iso_or_null(field(&campaign, "scheduled_at")),
            "contentVersion": js_number_value(number(field(&campaign, "content_version"))),
            "approval": field(&campaign, "approval"),
            "versions": versions,
            "email": email,
            "ad": ad_to_approve(db, &place, &campaign).await?,
        },
        "waiting": open.is_some(),
    }))
}

fn review_visitor(opens: bool) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: if opens {
            Arc::new(|input: &Value| Some(PublicToken { kind: LINK_TOKEN.into(), value: text(input.get("link").unwrap_or(&Value::Null)) }))
        } else {
            Arc::new(|input: &Value| input.get("link").map(|link| PublicToken { kind: LINK_TOKEN.into(), value: text(link) }))
        },
        host: false,
        portal_host: false,
        form_on: None,
        may_call: vec![TEMPLATE_RENDER],
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

fn decision_out(request: &Row, campaign: &Row) -> Value {
    json!({
        "id": id_of(request),
        "campaignId": id_of(campaign),
        "status": field(request, "status"),
        "decidedAt": iso_or_null(field(request, "decided_at")),
        "comment": or_null(field(request, "comment")),
        "campaignStatus": field(campaign, "status"),
        "scheduledAt": iso_or_null(field(campaign, "scheduled_at")),
    })
}

async fn goes_out(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, campaign: &Row) -> Result<bool, Error> {
    match field(campaign, "type").as_str() {
        Some("email" | "ad") => return Ok(false),
        Some("social") => {}
        _ => return Ok(true),
    }
    let accounts = accounts_here(db, place, &str_list(field(campaign, "account_ids"))).await?;
    if accounts.is_empty() {
        return Ok(false);
    }
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        return Ok(check_post(&content_of(campaign), &accounts, nets).await?.is_empty());
    }
    Ok(filled_problems(ctx, &content_of(campaign), &accounts, nets).await?.is_empty())
}

struct Settle<'a> {
    ctx: &'a Ctx,
    db: &'a Db,
    place: &'a Place,
    nets: &'a SocialNets,
    open: &'a Row,
    approve: bool,
    comment: Value,
    now: i64,
}

impl Settle<'_> {
    async fn sender(&self, campaign: &Row) -> Result<Option<DispatchSender>, Error> {
        if self.ctx.tenant.principal.kind != PrincipalKind::Visitor {
            return Ok(scheduled_by(&self.ctx.tenant, SCHEDULE_TOOL));
        }
        let Some(sender) = kept_sender(field(campaign, "scheduled_by")).or_else(|| kept_sender(field(self.open, "requester"))) else { return Ok(None) };
        let user = if sender.kind == PrincipalKind::User { Some(&sender.id) } else { sender.on_behalf_of.as_ref() };
        let may = match user {
            Some(user) => user_access(self.db, self.place, user).await?.is_some_and(|a| a.may(MARKETING, release_right(campaign))),
            None => true,
        };
        Ok(may.then_some(sender))
    }

    async fn settle(&self, campaign: &Row) -> Result<Row, Error> {
        let (ctx, db, place) = (self.ctx, self.db, self.place);
        if !self.approve
            && field(campaign, "type").as_str() == Some("ad")
            && let Some(ad) = ad_row(db, place, &id_of(campaign), false).await?.filter(|a| field(a, "asked_change").is_object())
        {
            drop_changes(ctx, db, place, &ad).await?;
            let now = live_campaign(db, place, &id_of(campaign), true, None).await?;
            return Ok(change_post(ctx, db, place, &now, &obj(vec![("approval_comment", self.comment.clone())])).await?.0);
        }
        let mut values = obj(vec![("approval", json!(if self.approve { "approved" } else { "rejected" })), ("approval_comment", self.comment.clone())]);
        let status = madops_base::z::value_string(field(campaign, "status"));
        if self.approve {
            values.insert("approved_version".into(), js_number_value(number(field(campaign, "content_version"))));
            if field(campaign, "type").as_str() == Some("social") {
                values.insert("approved_request_id".into(), json!(id_of(self.open)));
            }
            let sender = self.sender(campaign).await?;
            if sender.is_none() && status == "waiting-approval" {
                values.insert("status".into(), json!("draft"));
            } else if sender.is_some() && matches!(status.as_str(), "draft" | "waiting-approval" | "failed") && goes_out(ctx, db, place, self.nets, campaign).await? {
                values.insert("status".into(), json!("scheduled"));
                values.insert("scheduled_by".into(), serde_json::to_value(sender).unwrap_or(Value::Null));
                let at = field(campaign, "scheduled_at").as_str().and_then(madops_base::js::date_parse);
                if at.is_none_or(|at| at < self.now) {
                    values.insert("scheduled_at".into(), json!(madops_base::json::iso_ms(self.now)));
                }
                if field(campaign, "type").as_str() == Some("social") && ctx.tenant.principal.kind != PrincipalKind::Visitor {
                    let kept_content = content_of(campaign);
                    let filled = filled_post(ctx, &kept_content, &str_list(field(campaign, "account_ids")), None, None).await?;
                    let names = Value::Object(filled.value_names.clone());
                    let had = kept_content.get("valueNames").cloned().unwrap_or_else(|| json!({}));
                    if !filled.value_names.is_empty() && !same_stored(&had, &names) {
                        let mut content = field(campaign, "content").as_object().cloned().unwrap_or_default();
                        content.insert("valueNames".into(), names);
                        values.insert("content".into(), Value::Object(content));
                    }
                }
            }
        } else if matches!(status.as_str(), "scheduled" | "waiting-approval") {
            values.insert("status".into(), json!("draft"));
        }
        Ok(change_post(ctx, db, place, campaign, &values).await?.0)
    }
}

async fn approval_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let now = ctx.now();
    let before = counted(&ctx, db, &place, locked_campaign_series(db, &place, &text(&input["id"]), None).await?).await?;
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let decided_by: String;
    let decider: String;
    let mut reviewed_link: Option<Row> = None;
    if visitor {
        let link = match input.get("link").and_then(Value::as_str) {
            None => None,
            Some(token) => link_by_token(db, &place, token, true).await?,
        };
        let Some(link) = link.filter(|l| field(l, "campaign_id").as_str() == Some(id_of(&before).as_str())) else { return Err(not_found().into()) };
        refuse_expired(db, &place, &link, now).await?;
        decided_by = format!("review-link:{}", id_of(&link));
        decider = madops_base::z::value_string(field(&link, "email"));
        reviewed_link = Some(link);
    } else {
        let user_id = ctx.tenant.principal.id.clone();
        decided_by = format!("user:{user_id}");
        decider = user_in_sub_account(db, &place, &user_id).await?.name;
    }
    let approve = input["decision"].as_str() == Some("approve");
    let comment = input.get("comment").cloned().unwrap_or(Value::Null);
    let open = match waiting_request(db, &place, &id_of(&before), true).await? {
        Some(o) => Some(o),
        None => series_request(db, &place, &before, true).await?,
    };
    if let Some(link) = &reviewed_link
        && !link_shows_version(link, &before, open.as_ref())
    {
        return Err(link_outdated().into());
    }
    let word = if approve { "approved" } else { "rejected" };
    let Some(open) = open else {
        let last = last_decided(db, &place, &id_of(&before)).await?;
        if let Some(last) = last
            && field(&last, "status").as_str() == Some(word)
            && field(&before, "approval").as_str() == Some(word)
            && field(&last, "decided_by").as_str() == Some(decided_by.as_str())
        {
            return Ok(kept(&ctx, decision_out(&last, &before)));
        }
        return Err(invalid("id", "This Campaign is not waiting for approval.").into());
    };
    let principal_id = ctx.tenant.principal.id.clone();
    let required_client = field(&open, "client_review_email").as_str().map(str::to_owned);
    let requester_review = required_client.as_deref().is_some_and(|c| !c.is_empty()) && field(&open, "requested_by_user").as_str() == Some(principal_id.as_str());
    if !visitor && !requester_review && !str_list(field(&open, "approver_ids")).contains(&principal_id) {
        return Err(forbidden("Only the Users this Campaign was sent to for approval decide it.", None).into());
    }
    if approve && !visitor && required_client.as_deref().is_none_or(str::is_empty) {
        let asked = kept_sender(field(&open, "requester"));
        if asked.is_some_and(|a| a.kind == PrincipalKind::User && a.id == principal_id) {
            return Err(forbidden("You asked for this approval, so someone else has to give it.", None).into());
        }
        let right = release_right(&before);
        if !may_do(&ctx, &place, MARKETING, right).await? {
            return Err(forbidden(format!("Approving this {} lets it go out, and your Role may not {} one.", kind_words(&before), right.as_str()), None).into());
        }
    }
    let version = number(field(&before, "content_version"));
    let made_of = field(reviewed_link.as_ref().unwrap_or(&open), "content_version");
    let ad = field(&before, "type").as_str() == Some("ad");
    let asked = Some(number(made_of)).filter(|_| ad || (field(&before, "type").as_str() == Some("email") && !made_of.is_null()));
    if let Some(shown) = input.get("contentVersion").and_then(Value::as_f64).or(asked)
        && shown != version
    {
        if ad {
            return Err(invalid("contentVersion", "This ad changed since you saw it. Look at it as it is now, then decide.").into());
        }
        return Err(invalid(
            "contentVersion",
            format!(
                "This {} changed since the version you were shown ({}; it is at version {} now). It now reads: \"{}\". Look at it again before deciding.",
                kind_words(&before),
                madops_base::json::js_number(shown),
                madops_base::json::js_number(version),
                campaign_words(&before)
            ),
        )
        .into());
    }
    if required_client.as_deref().is_some_and(|c| !c.is_empty()) && !visitor {
        let comment_text = input.get("comment").and_then(Value::as_str).unwrap_or_default().to_owned();
        let decision = text(&input["decision"]);
        let saved = field(&open, "staff_review");
        if saved.is_object()
            && saved["userId"].as_str() == Some(principal_id.as_str())
            && saved["contentVersion"].as_f64() == Some(version)
            && saved["comment"].as_str() == Some(comment_text.as_str())
            && saved["recommendation"].as_str() == Some(decision.as_str())
        {
            return Ok(kept(&ctx, decision_out(&open, &before)));
        }
        let review = json!({
            "userId": principal_id,
            "name": decider,
            "recommendation": decision,
            "contentVersion": js_number_value(version),
            "comment": comment_text,
            "at": madops_base::json::iso_ms(now),
        });
        let (row, _) = change_row(&ctx, db, &place, &APPROVAL, &open, &obj(vec![("staff_review", review)]), false).await?;
        return Ok(decision_out(&row, &before));
    }
    let (decided, _) = change_row(
        &ctx,
        db,
        &place,
        &APPROVAL,
        &open,
        &obj(vec![
            ("status", json!(word)),
            ("decided_by", json!(decided_by)),
            ("decider", json!(decider)),
            ("decided_at", json!(madops_base::json::iso_ms(now))),
            ("comment", comment.clone()),
            ("content_version", js_number_value(version)),
        ]),
        false,
    )
    .await?;
    let settler = Settle { ctx: &ctx, db, place: &place, nets: &nets, open: &open, approve, comment: comment.clone(), now };
    let mut row = settler.settle(&before).await?;
    if approve && !visitor && field(&row, "type").as_str() == Some("email") && field(&row, "status").as_str() == Some("draft")
        && let Some(at) = field(&row, "scheduled_at").as_str().and_then(madops_base::js::date_parse)
    {
        let mut ask = obj(vec![("id", json!(id_of(&row)))]);
        if at > now {
            ask.insert("at".into(), json!(madops_base::json::iso_ms(at)));
        }
        ctx.tools().call(EMAIL_SCHEDULE, Value::Object(ask)).await?.into_result()?;
        row = live_campaign(db, &place, &id_of(&row), false, None).await?;
    }
    let event_type = if approve { "marketing.campaign.approved" } else { "marketing.campaign.rejected" };
    if let Some(series_id) = field(&before, "series_id").as_str() {
        let mut unseen: Vec<Row> = Vec::new();
        for follower in series_followers(db, &place, series_id, &[id_of(&before)]).await? {
            if !sends_same(&follower, &before) {
                unseen.push(follower);
                continue;
            }
            let settled = settler.settle(&follower).await?;
            ctx.activity.event(BusinessEventInput::new(
                event_type,
                obj(vec![
                    ("campaignId", json!(id_of(&settled))),
                    ("type", field(&settled, "type").clone()),
                    ("requestId", json!(id_of(&open))),
                    ("decidedBy", json!(decided_by)),
                    ("comment", comment.clone()),
                    ("attentionResolved", json!(overdue_attention(&id_of(&settled)))),
                ]),
            ));
        }
        let time = |r: &Row| field(r, "scheduled_at").as_str().and_then(madops_base::js::date_parse).unwrap_or(9_007_199_254_740_991);
        unseen.sort_by(|a, b| time(a).cmp(&time(b)).then_with(|| if id_of(a) < id_of(b) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }));
        if let Some(first) = unseen.first() {
            ask_as(&ctx, db, &place, first, &decided).await?;
        }
    }
    let requester = field(&open, "requested_by_user").as_str().map(str::to_owned);
    let mut data = obj(vec![
        ("campaignId", json!(id_of(&row))),
        ("type", field(&row, "type").clone()),
        ("requestId", json!(id_of(&open))),
        ("decidedBy", json!(decided_by)),
        ("comment", comment.clone()),
        ("attentionResolved", json!(overdue_attention(&id_of(&row)))),
    ]);
    if let Some(requester) = requester {
        let body = match input.get("comment").and_then(Value::as_str) {
            Some(c) => c.to_owned(),
            None => campaign_words(&row),
        };
        let word = match (approve, field(&row, "status").as_str()) {
            (false, _) => "not approved",
            (true, Some("draft")) => "approved and is ready to schedule",
            (true, _) => "approved",
        };
        let title = format!("Your {} was {word}", kind_words(&row));
        data.insert("notify".into(), json!({ "userIds": [requester], "kind": "record.changed", "title": title, "body": body, "recordId": id_of(&row), "recordKind": page_kind(&row) }));
    }
    ctx.activity.event(BusinessEventInput::new(event_type, data));
    Ok(decision_out(&decided, &row))
}

async fn approval_overdue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "campaignId": null, "overdue": false });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("campaignId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let mut params = place_params(&place);
    params.push(Param::from(id.as_str()));
    let campaign = db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first().map(row_of);
    let at = campaign.as_ref().and_then(|c| field(c, "scheduled_at").as_str().and_then(madops_base::js::date_parse));
    let Some(campaign) = campaign.filter(|c| field(c, "deleted_at").is_null() && field(c, "status").as_str() == Some("waiting-approval")) else {
        return Ok(kept(&ctx, json!({ "campaignId": id, "overdue": false })));
    };
    if at.is_none_or(|at| at > ctx.now() + 1_000) {
        return Ok(kept(&ctx, json!({ "campaignId": id, "overdue": false })));
    }
    let cid = id_of(&campaign);
    let page = if field(&campaign, "type").as_str() == Some("email") { "emails" } else { "posts" };
    ctx.activity.event(BusinessEventInput::new(
        "marketing.campaign.approval-overdue",
        obj(vec![
            ("campaignId", json!(cid)),
            (
                "attention",
                json!({
                    "key": overdue_attention(&cid),
                    "kind": "campaign-approval-overdue",
                    "title": format!("A {} missed its time waiting for approval", kind_words(&campaign)),
                    "detail": "Nothing went out. Ask the approvers again, or choose a new time.",
                    "about": { "kind": CAMPAIGN.kind, "id": cid },
                    "fix": { "label": "Choose a new time", "tool": "campaigns.reschedule", "input": { "id": cid }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("marketing/{page}/{cid}")) },
                    "right": { "module": MARKETING, "action": "edit" },
                }),
            ),
        ]),
    ));
    Ok(json!({ "campaignId": cid, "overdue": true }))
}

pub fn approval_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "campaigns.approval.request",
            title: "Send a Campaign for approval",
            description: "Sends a Campaign to chosen approvers (Users of the Sub-account other than whoever asks, who may view Marketing and publish posts and ads or send email Campaigns, such as the client's Owner), who each get a Notification, see each network's version and approve or reject it. Asking again adds approvers to the open request. A scheduled Campaign waits until approved; one still waiting at its time is not sent, and Needs attention says so. A scheduled email Campaign's send is taken back before it starts, and it is sent again once approved. A change to what goes out after approval asks the same approvers again. Agents can ask for approval but never give it. For someone outside the Sub-account, use campaigns.review-links.create.",
            input: z::object([("id", ID.clone()), ("approverIds", z::array(ID.clone()).min(1).max(20)), ("message", z::string().max(2000).optional().describe("A note to the approvers."))]),
            output: z::object([("id", ID.clone()), ("requestId", ID.clone()), ("campaignId", ID.clone()), ("status", z::enumeration(&["waiting", "approved", "rejected", "withdrawn"])), ("contentVersion", z::number().int()), ("approverIds", z::array(ID.clone())), ("message", z::string()), ("requestedBy", z::string()), ("requestedAt", instant()), ("decidedBy", z::string().nullable()), ("decider", z::string().nullable()), ("decidedAt", instant().nullable()), ("comment", z::string().nullable()), ("reviewLinks", z::array(review_link())), ("campaign", z::object([("id", ID.clone()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("name", z::string()), ("status", campaign_status()), ("at", instant()), ("scheduledAt", instant().nullable()), ("endsAt", instant().nullable()), ("accountIds", z::array(ID.clone())), ("tags", z::array(z::string())), ("approval", approval_state()), ("outside", z::boolean()), ("summary", z::string()), ("seriesId", ID.clone().nullable().describe("The repeating series a social post belongs to, null when it does not repeat."))]))]),
            tables: vec!["campaigns", "campaign_approvals", "campaign_targets", "email_ab_tests"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "approverIds": [EXAMPLE_ID] })],
            includes: vec!["records.bulk.get", "records.bulk.status", "records.bulk.cancel", "custom-values.list", "phone-numbers.list", "email-templates.render"],
            handler: handler(approval_request),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.review-links.create",
            title: "Make a review link for an outside reviewer",
            description: "Makes a review link for someone outside the Sub-account (by their email), which opens only this Campaign, with each network's version, and lets them approve or reject it, for 7 days. It sends the Campaign for approval if it is not waiting already. The answer's url is the link to send them, answered only to a person whose Role may make review links (null to code), as whoever holds it approves the Campaign; asking again for the same email while its link works answers the same link. Only a person makes review links.",
            input: z::object([("id", ID.clone()), ("email", z::email().max(320))]),
            output: z::object([("id", ID.clone()), ("campaignId", ID.clone()), ("email", z::string()), ("url", z::string().nullable()), ("expiresAt", instant())]),
            tables: vec!["campaigns", "campaign_approvals", "campaign_review_links", "campaign_targets"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::User],
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "email": "owner@acme.example" })],
            includes: vec!["records.bulk.status", "brands.theme.get", "custom-values.list", "phone-numbers.list", "email-templates.render"],
            bearer: Some((vec!["url"], RoleAction::Create)),
            handler: handler(review_links_create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.review-links.revoke",
            title: "Revoke an outside reviewer's link",
            description: "Revokes a review link: from now on it opens nothing, exactly as an unknown link, and its reviewer can no longer approve or reject. The rest of the approval request stays as it is. Undo makes the link work again until its end. Only a person revokes review links.",
            input: z::object([("id", ID.clone())]),
            output: review_link(),
            tables: vec!["campaign_review_links"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::User],
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(review_links_revoke),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.review-links.open",
            title: "Open a Campaign from its review link",
            description: "What an outside reviewer's link opens, with no sign-in: the one Campaign it was made for, with its saved email, each social network's version or the ad as it would run, its time and whether it waits for a decision. An expired link says so.",
            input: z::object([("link", z::string().min(22).max(512))]),
            output: z::object([("email", z::string()), ("expiresAt", instant()), ("campaign", z::object([("id", ID.clone()), ("type", z::string()), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("contentVersion", z::number().int()), ("approval", approval_state()), ("versions", z::array(z::object([("accountId", ID.clone()), ("network", z::string()), ("networkLabel", z::string()), ("name", z::string()), ("text", z::string()), ("media", z::array(stored_media())), ("firstComment", z::string().nullable()), ("link", z::string().nullable()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).describe("The network's own settings this version goes with (a title, a privacy level); empty when none."))]))), ("email", z::object([("subject", z::string()), ("html", z::string()), ("text", z::string()), ("variantB", z::object([("subject", z::string()), ("html", z::string()), ("text", z::string())]).nullable())]).nullable()), ("ad", ad_to_approve_schema())])), ("waiting", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "link": "cr-0123456789abcdefghijklmnop" })],
            includes: vec!["email-templates.render"],
            visitor: Some(review_visitor(true)),
            handler: handler(review_links_open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.approval.decide",
            title: "Approve or reject a Campaign",
            description: "An approver's decision on a Campaign waiting for approval: approve (a draft post, one waiting at its time or an email Campaign with a time is then scheduled in the approver's name, at its time or now if that passed; an email Campaign with no time stays a draft, ready to schedule), or reject with a comment (it goes back to a draft with the comment, and whoever asked gets a Notification). Give contentVersion, the version you were shown: if the Campaign changed since, the decision is refused with what it says now. Only the Users it was sent to decide, or an outside reviewer with its review link (link); agents never give approval. A repeating post's series waits on one request: deciding it, from any of its posts, decides every post of the series waiting on it that sends what you were shown (the post you decide from); a post changed since is not decided and is asked again on its own, its approvers told of the change. On a revised social post waiting specifically for its previous outside reviewer, staff feedback leaves the request waiting for that client's decision. A decision cannot be undone; send it for approval again.",
            input: z::object([("id", ID.clone()), ("decision", z::enumeration(&["approve", "reject"])), ("comment", z::string().trim().max(2000).optional()), ("contentVersion", z::number().int().gt(0).optional()), ("link", z::string().min(22).max(512).optional().describe("An outside reviewer's review link token."))]),
            output: z::object([("id", ID.clone()), ("campaignId", ID.clone()), ("status", z::enumeration(&["waiting", "approved", "rejected", "withdrawn"])), ("decidedAt", instant().nullable()), ("comment", z::string().nullable()), ("campaignStatus", campaign_status()), ("scheduledAt", instant().nullable())]),
            tables: vec!["campaigns", "campaign_approvals", "campaign_targets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A decision stands; send the Campaign for approval again (campaigns.approval.request)."),
            principals: vec![PrincipalKind::User, PrincipalKind::Visitor],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "decision": "approve" }), json!({ "id": EXAMPLE_ID, "decision": "reject", "comment": "too long" })],
            includes: vec!["custom-values.list", "phone-numbers.list", "email-campaigns.schedule", "email-templates.render"],
            visitor: Some(review_visitor(false)),
            handler: handler(approval_decide),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.approval.overdue",
            title: "Say a Campaign waits for approval past its time",
            description: "For the platform's timers only: when a Campaign's time comes while it still waits for approval, nothing goes, and Needs attention lists it with a way to reschedule.",
            input: due_event(),
            output: z::object([("campaignId", ID.clone().nullable()), ("overdue", z::boolean())]),
            tables: vec!["campaigns"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("It only says what happened; deciding or moving the Campaign clears it."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "marketing.campaign.approval-due", "recordKind": null, "recordId": null, "data": { "campaignId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T09:00:00.000Z" })],
            handler: handler(approval_overdue),
            ..Tool::default()
        }),
    ]
}
