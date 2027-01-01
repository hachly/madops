// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::schemas::ID;
use madops_base::record::state::{Put, RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{Place, acting_user, db_of};
use madops_base::seams::engine::{DispatchSender, ScheduledEventInput, cancel_events, schedule_event};
use madops_base::visibility::RecordVisibility;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::counted;
use crate::marketing::common::{CAMPAIGN, content_of, kept_sender, live_campaign};
use crate::objects::{
    ObjectKind, ObjectUndo, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_slice, load_row, log_change, must_load, number, obj, principal_of, row_of, rows_of,
    same_stored, snapshot_of, str_list, text, undo_target, version_of,
};
use madops_base::record::place_params;

pub static APPROVAL: ObjectKind = ObjectKind::new(
    "campaign-approval",
    "campaign_approvals",
    &[
        "campaign_id",
        "content_version",
        "status",
        "approver_ids",
        "message",
        "requested_by",
        "requested_by_user",
        "requester",
        "requested_at",
        "decided_by",
        "decider",
        "decided_at",
        "comment",
        "client_review_email",
        "staff_review",
    ],
    Remove::Values(r#"{"status":"withdrawn"}"#),
);

pub const OVERDUE_TOOL: &str = "campaigns.approval.overdue";

fn overdue_key(campaign_id: &str) -> String {
    format!("campaign-approval-overdue:{campaign_id}")
}

pub fn overdue_attention(campaign_id: &str) -> String {
    format!("campaign-approval-overdue:campaign:{campaign_id}")
}

fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn staff_review() -> Schema {
    z::object([
        ("name", z::string()),
        ("userId", ID.clone()),
        ("at", instant()),
        ("comment", z::string()),
        ("recommendation", z::enumeration(&["approve", "reject"])),
        ("contentVersion", z::number().int()),
    ])
}

fn previous_client(request: &Row) -> Option<String> {
    if let Value::String(email) = field(request, "client_review_email") {
        return Some(email.clone());
    }
    if field(request, "approver_ids").as_array().is_some_and(|a| !a.is_empty()) {
        return None;
    }
    if text(field(request, "decided_by")).starts_with("review-link:") {
        let decider = text(field(request, "decider"));
        return if decider.is_empty() { None } else { Some(decider) };
    }
    None
}

pub fn by_version(campaign: &Row) -> bool {
    matches!(field(campaign, "type").as_str(), Some("social" | "ad" | "email"))
}

pub fn share_review_attention(campaign_id: &str) -> String {
    format!("campaign-client-review-share:{campaign_id}")
}

fn flag_review_link(ctx: &Ctx, campaign: &Row, email: &str) {
    let id = id_of(campaign);
    ctx.activity.event(BusinessEventInput::new(
        "marketing.campaign.client-review-needed",
        obj(vec![
            ("campaignId", json!(id)),
            (
                "attention",
                json!({
                    "key": share_review_attention(&id),
                    "kind": "campaign-client-review-share",
                    "title": format!("Share the revised {} for client approval", kind_words(campaign)),
                    "detail": format!("It changed. Share a new review link with {email}."),
                    "about": { "kind": CAMPAIGN.kind, "id": id },
                    "fix": {
                        "label": "Share review link",
                        "tool": "campaigns.review-links.create",
                        "input": { "id": id, "email": email },
                        "url": madops_base::attention::fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("marketing/{}/{id}", match page_kind(campaign) { "ad" => "ads", "email-campaign" => "emails", _ => "posts" })),
                    },
                    "right": { "module": "marketing", "action": "create" },
                }),
            ),
        ]),
    ));
}

pub async fn refresh_client_review(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row) -> Result<(), Error> {
    let campaign = &counted(ctx, db, place, campaign.clone()).await?;
    let Some(open) = waiting_request(db, place, &id_of(campaign), true).await? else { return Ok(()) };
    if !field(&open, "client_review_email").is_string() || number(field(&open, "content_version")) == number(field(campaign, "content_version")) {
        return Ok(());
    }
    change_row(ctx, db, place, &APPROVAL, &open, &obj(vec![("status", json!("withdrawn"))]), false).await?;
    ask_as(ctx, db, place, campaign, &open).await?;
    Ok(())
}

pub fn review_link() -> Schema {
    z::object([("id", ID.clone()), ("email", z::string()), ("status", z::enumeration(&["active", "revoked"])), ("expiresAt", instant()), ("expired", z::boolean())])
}

pub fn link_out(row: &Row, now: i64) -> Value {
    let expires_at = iso_or_null(field(row, "expires_at")).unwrap_or_else(|| madops_base::json::iso_ms(0));
    let expired = madops_base::js::date_parse(&expires_at).is_some_and(|at| at <= now);
    json!({
        "id": id_of(row),
        "email": text(field(row, "email")),
        "status": if field(row, "status").as_str() == Some("revoked") { "revoked" } else { "active" },
        "expiresAt": expires_at,
        "expired": expired,
    })
}

async fn one_row(db: &Db, sql: &str, params: Vec<Param>) -> Result<Option<Row>, Error> {
    Ok(db.query(sql, &params).await?.first().map(row_of))
}

async fn all_rows(db: &Db, sql: &str, params: Vec<Param>) -> Result<Vec<Row>, Error> {
    Ok(rows_of(&db.query(sql, &params).await?))
}

pub async fn links_of(db: &Db, place: &Place, campaign_id: &str) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    all_rows(db, "SELECT * FROM campaign_review_links WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 ORDER BY created_at, id", params).await
}

pub fn approval_request() -> Schema {
    z::object([
        ("requestId", ID.clone()),
        ("status", z::enumeration(&["waiting", "approved", "rejected", "withdrawn"])),
        ("contentVersion", z::number().int()),
        ("approverIds", z::array(ID.clone())),
        ("message", z::string()),
        ("requestedBy", z::string()),
        ("requestedAt", instant()),
        ("decidedBy", z::string().nullable()),
        ("decider", z::string().nullable()),
        ("decidedAt", instant().nullable()),
        ("comment", z::string().nullable()),
        ("reviewLinks", z::array(review_link())),
        ("clientReviewEmail", z::string().nullable()),
        ("staffReview", staff_review().nullable()),
    ])
    .nullable()
}

fn js_number_value(n: f64) -> Value {
    madops_base::z::number_value(n)
}

pub async fn approval_request_of(ctx: &Ctx, db: &Db, place: &Place, campaign_id: &str) -> Result<Value, Error> {
    let own = waiting_request(db, place, campaign_id, false).await?;
    let mut request = own.clone();
    if request.is_none() {
        let mut params = place_params(place);
        params.push(Param::from(campaign_id));
        let campaign = one_row(db, "SELECT id, series_id, approval FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params).await?;
        if let Some(campaign) = campaign {
            request = series_request(db, place, &campaign, false).await?;
        }
    }
    if request.is_none() {
        request = last_decided(db, place, campaign_id).await?;
    }
    let Some(request) = request else { return Ok(Value::Null) };
    let now = ctx.services.now();
    let client = field(&request, "client_review_email");
    let request_id = id_of(&request);
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    let email = one_row(db, "SELECT id FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND type = 'email'", params).await?.is_some();
    let links: Vec<Value> = links_of(db, place, campaign_id)
        .await?
        .iter()
        .filter(|l| {
            !madops_base::js::truthy(client) || (text(field(l, "approval_request_id")) == request_id && field(l, "approval_request_id").is_string() && (email || same_number(field(l, "content_version"), field(&request, "content_version"))))
        })
        .map(|l| link_out(l, now))
        .collect();
    let staff = match field(&request, "staff_review") {
        Value::Null => Value::Null,
        v => staff_review().nullable().parse(v).map_err(|_| Error::other("a stored staff review does not parse"))?,
    };
    Ok(json!({
        "requestId": request_id,
        "status": field(&request, "status"),
        "contentVersion": js_number_value(number(field(&request, "content_version"))),
        "approverIds": match field(&request, "approver_ids") { Value::Null => json!([]), v => v.clone() },
        "message": text(field(&request, "message")),
        "requestedBy": text(field(&request, "requested_by")),
        "requestedAt": iso_or_null(field(&request, "requested_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "decidedBy": crate::objects::opt_str(&request, "decided_by"),
        "decider": crate::objects::opt_str(&request, "decider"),
        "decidedAt": iso_or_null(field(&request, "decided_at")),
        "comment": crate::objects::opt_str(&request, "comment"),
        "reviewLinks": links,
        "clientReviewEmail": crate::objects::opt_str(&request, "client_review_email"),
        "staffReview": staff,
    }))
}

fn same_number(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(_), Value::Number(_)) => number(a) == number(b),
        _ => false,
    }
}

pub fn approver_me() -> Schema {
    z::literal(json!("me")).describe("me lists only Campaigns whose open approval request waits for your decision.")
}

pub enum Approver {
    Anyone,
    User(String),
    Nobody,
}

pub fn approver_of(ctx: &Ctx, approver: &Value) -> Approver {
    if approver.is_null() {
        return Approver::Anyone;
    }
    match acting_user(&ctx.tenant) {
        Some(id) => Approver::User(id),
        None => Approver::Nobody,
    }
}

pub fn waits_for(param: &str) -> String {
    format!(
        "({param}::uuid IS NULL OR EXISTS (
  SELECT 1 FROM campaign_approvals a WHERE a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.campaign_id = c.id
    AND a.status = 'waiting' AND {param}::uuid = ANY (a.approver_ids)))"
    )
}

pub async fn waiting_request(db: &Db, place: &Place, campaign_id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    let sql = format!(
        "SELECT * FROM campaign_approvals WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status = 'waiting'
     ORDER BY requested_at DESC, id DESC LIMIT 1 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    one_row(db, &sql, params).await
}

pub async fn series_request(db: &Db, place: &Place, campaign: &Row, lock: bool) -> Result<Option<Row>, Error> {
    let Value::String(series) = field(campaign, "series_id") else { return Ok(None) };
    if field(campaign, "approval").as_str() != Some("requested") {
        return Ok(None);
    }
    let mut params = place_params(place);
    params.push(Param::from(series.as_str()));
    params.push(Param::from(id_of(campaign)));
    let sql = format!(
        "SELECT a.* FROM campaign_approvals a JOIN campaigns c ON c.sub_account_id = a.sub_account_id AND c.account_id = a.account_id AND c.id = a.campaign_id
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.status = 'waiting' AND c.series_id = $3 AND c.id <> $4 AND c.deleted_at IS NULL
      ORDER BY a.requested_at DESC, a.id DESC LIMIT 1 {}",
        if lock { "FOR UPDATE OF a" } else { "" }
    );
    one_row(db, &sql, params).await
}

pub async fn lock_series(db: &Db, place: &Place, series_id: &str) -> Result<(), Error> {
    let mut params = place_params(place);
    params.push(Param::from(series_id));
    all_rows(db, "SELECT id FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND series_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE", params).await?;
    Ok(())
}

pub async fn locked_campaign_series(db: &Db, place: &Place, id: &str, type_: Option<&str>) -> Result<Row, Error> {
    let series = field(&live_campaign(db, place, id, false, type_).await?, "series_id").clone();
    if let Value::String(series) = &series {
        lock_series(db, place, series).await?;
    }
    let campaign = live_campaign(db, place, id, true, type_).await?;
    if let Value::String(now) = field(&campaign, "series_id")
        && Value::String(now.clone()) != series
    {
        return Err(ToolError::new(ErrorCode::OperationInProgress, "The post just joined a different series. Try again.").into());
    }
    Ok(campaign)
}

pub async fn series_followers(db: &Db, place: &Place, series_id: &str, except: &[String]) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(series_id));
    params.push(Param::array(except));
    all_rows(
        db,
        "SELECT c.* FROM campaigns c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.series_id = $3 AND c.deleted_at IS NULL AND c.approval = 'requested' AND NOT (c.id = ANY ($4::uuid[]))
       AND NOT EXISTS (SELECT 1 FROM campaign_approvals a WHERE a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.campaign_id = c.id AND a.status = 'waiting')
     ORDER BY c.id FOR UPDATE OF c",
        params,
    )
    .await
}

pub async fn last_decided(db: &Db, place: &Place, campaign_id: &str) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(campaign_id));
    one_row(
        db,
        "SELECT * FROM campaign_approvals WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status IN ('approved', 'rejected')
     ORDER BY decided_at DESC, id DESC LIMIT 1",
        params,
    )
    .await
}

pub fn campaign_words(campaign: &Row) -> String {
    let type_ = text(field(campaign, "type"));
    if type_ == "social" || type_ == "profile-post" {
        return js_slice(&text(content_of(campaign).get("text").unwrap_or(&Value::Null)), 0, Some(200));
    }
    let name = text(field(campaign, "name"));
    let words = if name.is_empty() { text(field(campaign, "content").get("subject").unwrap_or(&Value::Null)) } else { name };
    js_slice(&words, 0, Some(200))
}

pub fn kind_words(campaign: &Row) -> &'static str {
    match text(field(campaign, "type")).as_str() {
        "social" => "social post",
        "email" => "email Campaign",
        "ad" => "ad",
        _ => "business profile post",
    }
}

pub fn page_kind(campaign: &Row) -> &'static str {
    match text(field(campaign, "type")).as_str() {
        "social" => "social-post",
        "email" => "email-campaign",
        "ad" => "ad",
        _ => "campaign",
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn file_request(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    campaign: &Row,
    approver_ids: &[String],
    message: &str,
    requester: Option<DispatchSender>,
    asked_as: Option<&Row>,
) -> Result<Row, Error> {
    let campaign = &counted(ctx, db, place, campaign.clone()).await?;
    let email = if by_version(campaign) { asked_as.and_then(previous_client) } else { None };
    let requester = match requester {
        Some(r) => serde_json::to_value(r).map_err(|e| Error::other(e.to_string()))?,
        None => Value::Null,
    };
    let requested_by = match asked_as {
        Some(a) => text(field(a, "requested_by")),
        None => principal_of(ctx),
    };
    let requested_by_user = match asked_as {
        Some(a) => field(a, "requested_by_user").clone(),
        None => acting_user(&ctx.tenant).map_or(Value::Null, Value::String),
    };
    let values: Map<String, Value> = obj(vec![
        ("id", json!(madops_base::ids::new_id())),
        ("campaign_id", json!(id_of(campaign))),
        ("content_version", js_number_value(number(field(campaign, "content_version")))),
        ("status", json!("waiting")),
        ("approver_ids", json!(approver_ids)),
        ("client_review_email", email.clone().map_or(Value::Null, Value::String)),
        ("message", json!(message)),
        ("requested_by", json!(requested_by)),
        ("requested_by_user", requested_by_user),
        ("requester", requester),
        ("requested_at", json!(madops_base::json::iso_ms(ctx.services.now()))),
    ]);
    let row = insert_row(db, place, &APPROVAL, &values).await?;
    log_change(ctx, &APPROVAL, None, &row);
    tell_approvers(ctx, campaign, &id_of(&row), approver_ids);
    if let Some(email) = email {
        flag_review_link(ctx, campaign, &email);
    }
    Ok(row)
}

pub fn tell_approvers(ctx: &Ctx, campaign: &Row, request_id: &str, approver_ids: &[String]) {
    let mut data = obj(vec![("campaignId", json!(id_of(campaign))), ("requestId", json!(request_id))]);
    if !approver_ids.is_empty() {
        data.insert(
            "notify".into(),
            json!({
                "userIds": approver_ids,
                "kind": "record.assigned",
                "title": format!("A {} waits for your approval", kind_words(campaign)),
                "body": campaign_words(campaign),
                "recordId": id_of(campaign),
                "recordKind": page_kind(campaign),
            }),
        );
    }
    ctx.activity.event(BusinessEventInput::new("marketing.campaign.approval-requested", data));
}

pub const BATCHES_AGAIN: &str = "It was to go in batches: once it is approved, set its time and batches again.";

pub async fn ask_again(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row, from: Option<&str>) -> Result<(), Error> {
    if field(campaign, "approval").as_str() != Some("requested") {
        return Ok(());
    }
    let id = id_of(campaign);
    if waiting_request(db, place, &id, false).await?.is_some() || series_request(db, place, campaign, false).await?.is_some() {
        return Ok(());
    }
    let prior = match field(campaign, "approved_request_id") {
        Value::String(request) => load_row(db, place, &APPROVAL, request, false).await?,
        _ => None,
    };
    let mut last = prior;
    if last.is_none() {
        last = last_decided(db, place, &id).await?;
    }
    if last.is_none()
        && let Some(from) = from.filter(|f| !f.is_empty())
    {
        last = last_decided(db, place, from).await?;
    }
    let Some(last) = last else { return Ok(()) };
    let asked_as = if by_version(campaign) && previous_client(&last).is_some() { Some(&last) } else { None };
    let message = text(field(&last, "message")).replace(BATCHES_AGAIN, "");
    file_request(ctx, db, place, campaign, &str_list(field(&last, "approver_ids")), message.trim(), kept_sender(field(&last, "requester")), asked_as).await?;
    Ok(())
}

pub fn sends_same(a: &Row, b: &Row) -> bool {
    let sent = |row: &Row| {
        let c = content_of(row);
        json!({
            "text": c["text"],
            "media": c["media"],
            "link": c["link"],
            "firstComment": c["firstComment"],
            "versions": c["versions"],
            "accountIds": match field(row, "account_ids") { Value::Null => json!([]), v => v.clone() },
        })
    };
    same_stored(&sent(a), &sent(b))
}

pub async fn ask_as(ctx: &Ctx, db: &Db, place: &Place, campaign: &Row, from: &Row) -> Result<Row, Error> {
    file_request(ctx, db, place, campaign, &str_list(field(from, "approver_ids")), &text(field(from, "message")), kept_sender(field(from, "requester")), Some(from)).await
}

pub async fn keep_decidable(ctx: &Ctx, db: &Db, place: &Place, series_id: Option<&str>, gone: &[Row], waited_on: &[Row]) -> Result<(), Error> {
    let asked = |r: &Row| iso_or_null(field(r, "requested_at")).and_then(|t| madops_base::js::date_parse(&t)).unwrap_or(0);
    let mut sorted: Vec<&Row> = waited_on.iter().collect();
    sorted.sort_by(|a, b| asked(a).cmp(&asked(b)).then_with(|| if madops_base::json::js_cmp(&id_of(a), &id_of(b)).is_lt() { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }));
    let Some(from) = sorted.last().map(|r| (*r).clone()) else { return Ok(()) };
    if let Some(series_id) = series_id {
        let mut params = place_params(place);
        params.push(Param::from(series_id));
        let first = one_row(
            db,
            "SELECT c.* FROM campaigns c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.series_id = $3 AND c.deleted_at IS NULL AND c.approval = 'requested'
         AND NOT EXISTS (SELECT 1 FROM campaign_approvals a WHERE a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.campaign_id = c.id AND a.status = 'waiting')
       ORDER BY c.scheduled_at NULLS LAST, c.id LIMIT 1",
            params,
        )
        .await?;
        if let Some(first) = first
            && series_request(db, place, &first, false).await?.is_none()
        {
            let holder = text(field(&from, "campaign_id"));
            if gone.iter().any(|post| id_of(post) == holder) {
                change_row(ctx, db, place, &APPROVAL, &from, &obj(vec![("campaign_id", json!(id_of(&first)))]), false).await?;
            } else {
                ask_as(ctx, db, place, &first, &from).await?;
            }
        }
    }
    for post in gone {
        if !field(post, "deleted_at").is_null() || field(post, "approval").as_str() != Some("requested") || waiting_request(db, place, &id_of(post), false).await?.is_some() {
            continue;
        }
        ask_as(ctx, db, place, post, &from).await?;
    }
    Ok(())
}

fn request_holder(state: Option<&Value>) -> Option<String> {
    match state?.get("campaign_id")? {
        Value::String(id) => Some(id.clone()),
        _ => None,
    }
}

pub struct ApprovalUndo {
    ordinary: ObjectUndo,
}

pub fn approval_undo_target() -> ApprovalUndo {
    ApprovalUndo { ordinary: undo_target(&APPROVAL) }
}

#[async_trait]
impl RecordUndoTarget for ApprovalUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.ordinary.lock_version(db, place, record_id).await
    }

    fn after(&self) -> Vec<String> {
        vec![CAMPAIGN.kind.to_owned()]
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let destination = request_holder(Some(state));
        let previous = request_holder(was);
        if let (Some(destination), Some(previous)) = (&destination, &previous)
            && destination != previous
        {
            let open = must_load(db, place, &APPROVAL, record_id, false).await?;
            let campaign = load_row(db, place, &CAMPAIGN, destination, false).await?;
            let gone = match &campaign {
                None => true,
                Some(c) => !field(c, "deleted_at").is_null() || field(c, "approval").as_str() != Some("requested"),
            };
            if field(&open, "status").as_str() == Some("waiting") && gone {
                let held = snapshot_of(&open, &APPROVAL);
                return Ok(Restored { version: version_of(&open), also_changed: None, put: Some(Put { before: Some(held.clone()), after: Some(held) }) });
            }
        }
        self.ordinary.restore(db, place, record_id, state, was, ctx).await
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        self.ordinary.describe(db, place, record_id, visibility).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(request) = load_row(db, place, &APPROVAL, &item.record_id, false).await? else { continue };
            let mut holders: Vec<Option<String>> = Vec::new();
            for holder in [request_holder(item.was.as_ref()), request_holder(Some(&Value::Object(request.clone())))] {
                if !holders.contains(&holder) {
                    holders.push(holder);
                }
            }
            for id in holders.into_iter().flatten() {
                let Some(campaign) = load_row(db, place, &CAMPAIGN, &id, true).await? else { continue };
                if field(&campaign, "type").as_str() != Some("social") || !field(&campaign, "deleted_at").is_null() || field(&campaign, "approval").as_str() != Some("requested") {
                    continue;
                }
                if waiting_request(db, place, &id, false).await?.is_none() && series_request(db, place, &campaign, false).await?.is_none() {
                    ask_as(ctx, db, place, &campaign, &request).await?;
                }
            }
        }
        Ok(())
    }
}

pub async fn watch_approval(db: &Db, campaign: &Row, now: i64) -> Result<(), Error> {
    let id = id_of(campaign);
    let at = field(campaign, "scheduled_at").as_str().and_then(madops_base::js::date_parse);
    if field(campaign, "status").as_str() == Some("waiting-approval")
        && field(campaign, "deleted_at").is_null()
        && let Some(at) = at
    {
        schedule_event(
            db,
            &ScheduledEventInput {
                data: Some(obj(vec![("campaignId", json!(id))])),
                now: Some(now),
                tool: Some(OVERDUE_TOOL.into()),
                ..ScheduledEventInput::new(overdue_key(&id), "marketing.campaign.approval-due", at)
            },
        )
        .await?;
    } else {
        cancel_events(db, &overdue_key(&id)).await?;
    }
    Ok(())
}
