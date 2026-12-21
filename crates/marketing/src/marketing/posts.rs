// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, NeedsPerson, ToolError};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::secrets::secrets;
use madops_base::seams::engine::{EnqueueSend, enqueue_send, scheduled_by};
use madops_base::shared::wall_clock;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::agents::{closed_to_outside_agents, hold_outside_agents, is_outside_agent};
use crate::marketing::approval_state::{
    Approver, approval_request, approval_request_of, approver_me, approver_of, ask_again, keep_decidable, locked_campaign_series, overdue_attention, refresh_client_review, series_request,
    waiting_request, waits_for, watch_approval,
};
use crate::marketing::common::{
    ACCOUNT, CAMPAIGN, MARKETING, SCHEDULE_TOOL, SOCIAL_CHANNEL, SOCIAL_MODULE, SOCIAL_TOKEN, SocialNets, TARGET, accounts_here, approval_state, check_post, comment_failed_key, comment_takers, content_of,
    instant, kept_sender, live_campaign, media_item, networks_of, post_answer, post_notes, post_tag, problem, social_post, targets_of, version, zone_here,
};
use crate::marketing::post_values::{POST_VALUE_READS, filled_post};
use crate::marketing::sync::{posts_ask, read_posts, sync_account};
use crate::objects::{Row, change_row, field, id_of, insert_row, js_slice, load_row, log_change, number, obj, principal_of, rows_of, row_of, same_stored, sending_ask, str_list, text};
use crate::outside::{again, outside};
use crate::providers::Net;

pub const MEDIA_READ: &str = "media.files.get";

pub async fn resolve_media(ctx: &Ctx, items: Option<&Vec<Value>>, path: &str) -> Result<Option<Vec<Value>>, Error> {
    let Some(items) = items else { return Ok(None) };
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if let Some(file_id) = item.get("fileId").filter(|v| !v.is_null()) {
            let got = ctx.tools().call(MEDIA_READ, json!({ "id": file_id })).await?;
            let file = match got {
                CallResult::Ok { data, .. } => data,
                CallResult::Err(error) => {
                    let message = if error.code == ErrorCode::NotFound { "That file is not in the media library (it may have been deleted).".to_owned() } else { error.message.clone() };
                    return Err(invalid(format!("{path}.{i}.fileId"), message).into());
                }
            };
            let name = text(file.get("name").unwrap_or(&Value::Null));
            if !file.get("deletedAt").unwrap_or(&Value::Null).is_null() {
                return Err(invalid(format!("{path}.{i}.fileId"), format!("{name} is in the media library's trash; restore it or pick another file.")).into());
            }
            let kind = text(file.get("kind").unwrap_or(&Value::Null));
            if kind != "image" && kind != "video" {
                return Err(invalid(format!("{path}.{i}.fileId"), format!("{name} is not an image or a video.")).into());
            }
            out.push(json!({
                "fileId": file_id,
                "url": file.get("publicUrl").cloned().unwrap_or(Value::Null),
                "kind": kind,
                "seconds": item.get("seconds").cloned().unwrap_or(Value::Null),
                "bytes": file.get("size").cloned().unwrap_or(Value::Null),
                "name": name,
            }));
        } else if let Some(url) = item.get("url").filter(|v| !v.is_null()) {
            let Some(kind) = item.get("kind").filter(|v| !v.is_null()) else {
                return Err(invalid(format!("{path}.{i}.kind"), "An outside file needs its kind: image or video.").into());
            };
            out.push(json!({
                "fileId": null,
                "url": url,
                "kind": kind,
                "seconds": item.get("seconds").cloned().unwrap_or(Value::Null),
                "bytes": item.get("bytes").cloned().unwrap_or(Value::Null),
                "name": "",
            }));
        } else {
            return Err(invalid(format!("{path}.{i}"), "A media item is a media library file (fileId) or an https address (url).").into());
        }
    }
    Ok(Some(out))
}

pub async fn chosen_accounts(db: &Db, place: &Place, account_ids: Option<&[String]>, group_id: Option<&str>) -> Result<Option<Vec<String>>, Error> {
    if account_ids.is_none() && group_id.is_none() {
        return Ok(None);
    }
    let mut ids: Vec<String> = account_ids.map(<[String]>::to_vec).unwrap_or_default();
    if let Some(group_id) = group_id {
        let found = rows_of(
            &db.query(
                "SELECT * FROM social_account_groups WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(group_id)],
            )
            .await?,
        );
        let Some(group) = found.first() else {
            return Err(ToolError::new(ErrorCode::NotFound, "Not found.").into());
        };
        ids.extend(str_list(field(group, "account_ids")));
    }
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    accounts_here(db, place, &unique).await?;
    Ok(Some(unique))
}

pub async fn versions_of(ctx: &Ctx, versions: Option<&Map<String, Value>>, account_ids: &[String]) -> Result<Option<Map<String, Value>>, Error> {
    let Some(versions) = versions else { return Ok(None) };
    let mut out = Map::new();
    for (id, v) in versions {
        if !account_ids.contains(id) {
            return Err(invalid(format!("versions.{id}"), "A tailored version is for one of the post's accounts.").into());
        }
        let media = resolve_media(ctx, v.get("media").and_then(Value::as_array), &format!("versions.{id}.media")).await?;
        let mut entry = Map::new();
        if let Some(t) = v.get("text") {
            entry.insert("text".into(), t.clone());
        }
        if let Some(media) = media {
            entry.insert("media".into(), Value::Array(media));
        }
        if let Some(c) = v.get("firstComment") {
            entry.insert("firstComment".into(), c.clone());
        }
        if let Some(Value::Object(options)) = v.get("options")
            && !options.is_empty()
        {
            entry.insert("options".into(), Value::Object(options.clone()));
        }
        out.insert(id.clone(), Value::Object(entry));
    }
    Ok(Some(out))
}

#[derive(Clone, Debug, Default)]
pub struct DraftInput {
    pub account_ids: Option<Vec<String>>,
    pub group_id: Option<String>,
    pub text: Option<String>,
    pub media: Option<Vec<Value>>,
    pub link: Option<Value>,
    pub first_comment: Option<Value>,
    pub versions: Option<Map<String, Value>>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub scheduled_at: Option<Value>,
    pub template_id: Option<String>,
}

impl DraftInput {
    pub fn from_input(input: &Value) -> Self {
        let strings = |key: &str| input.get(key).and_then(Value::as_array).map(|a| a.iter().map(text).collect::<Vec<_>>());
        let string = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            account_ids: strings("accountIds"),
            group_id: string("groupId"),
            text: string("text"),
            media: input.get("media").and_then(Value::as_array).cloned(),
            link: input.get("link").cloned(),
            first_comment: input.get("firstComment").cloned(),
            versions: input.get("versions").and_then(Value::as_object).cloned(),
            notes: string("notes"),
            tags: strings("tags"),
            scheduled_at: input.get("scheduledAt").cloned(),
            template_id: string("templateId"),
        }
    }
}

pub async fn draft_post(ctx: &Ctx, db: &Db, place: &Place, input: &DraftInput) -> Result<Row, Error> {
    let account_ids = chosen_accounts(db, place, input.account_ids.as_deref(), input.group_id.as_deref()).await?.unwrap_or_default();
    let content = json!({
        "text": input.text.clone().unwrap_or_default(),
        "media": resolve_media(ctx, input.media.as_ref(), "media").await?.unwrap_or_default(),
        "link": input.link.clone().unwrap_or(Value::Null),
        "firstComment": input.first_comment.clone().unwrap_or(Value::Null),
        "versions": versions_of(ctx, input.versions.as_ref(), &account_ids).await?.unwrap_or_default(),
    });
    let mut tags: Vec<String> = Vec::new();
    for tag in input.tags.clone().unwrap_or_default() {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let row = insert_row(
        db,
        place,
        &CAMPAIGN,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("type", json!("social")),
            ("status", json!("draft")),
            ("scheduled_at", input.scheduled_at.clone().unwrap_or(Value::Null)),
            ("content", content),
            ("account_ids", json!(account_ids)),
            ("tags", json!(tags)),
            ("notes", json!(input.notes.clone().unwrap_or_default())),
            ("template_id", input.template_id.clone().map_or(Value::Null, Value::String)),
            ("created_by", json!(principal_of(ctx))),
        ]),
    )
    .await?;
    log_change(ctx, &CAMPAIGN, None, &row);
    let mut data = obj(vec![("postId", json!(id_of(&row)))]);
    if let Some(template) = &input.template_id {
        data.insert("templateId".into(), json!(template));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.social-post.drafted", data));
    Ok(row)
}

pub fn reopened(before: &Row, content_changed: bool) -> Row {
    let mut values = Map::new();
    if !content_changed {
        return values;
    }
    values.insert("content_version".into(), crate::objects::js_number_value(number(field(before, "content_version")) + 1.0));
    if field(before, "approval").as_str() == Some("approved") {
        values.insert("approval".into(), json!("requested"));
        if field(before, "status").as_str() == Some("scheduled") {
            values.insert("status".into(), json!("waiting-approval"));
        }
    }
    values
}

pub async fn hold_targets(db: &Db, place: &Place, campaign_id: &str) -> Result<(), Error> {
    db.execute(
        "UPDATE campaign_targets SET status = 'pending', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status IN ('queued', 'waiting-reconnect')",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(campaign_id)],
    )
    .await?;
    Ok(())
}

pub async fn queue_post(db: &Db, place: &Place, post: &Row, now: i64, only: Option<&[String]>) -> Result<(), Error> {
    let account_ids: Vec<String> = str_list(field(post, "account_ids")).into_iter().filter(|id| only.is_none_or(|o| o.contains(id))).collect();
    let accounts = accounts_here(db, place, &account_ids).await?;
    let post_id = id_of(post);
    let existing = targets_of(db, place, &post_id, true).await?;
    let at = field(post, "scheduled_at").as_str().and_then(madops_base::js::date_parse).unwrap_or(now);
    let after = ((at - now) as f64 / 1000.0).max(0.0);
    let place_params = || vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())];
    for account in &accounts {
        let account_id = id_of(account);
        let target = existing.iter().find(|t| text(field(t, "social_account_id")) == account_id);
        if let Some(t) = target
            && matches!(field(t, "status").as_str(), Some("published" | "queued" | "unknown"))
        {
            continue;
        }
        let waits = field(account, "status").as_str() != Some("connected");
        let reason = if waits { Value::String(format!("{} needs to reconnect.", text(field(account, "name")))) } else { Value::Null };
        let id = match target {
            Some(t) => {
                let mut id = id_of(t);
                let mut params = place_params();
                params.push(Param::from(id.as_str()));
                params.push(Param::from(if waits { "waiting-reconnect" } else { "queued" }));
                params.push(Param::from_value(&reason));
                db.execute("UPDATE campaign_targets SET status = $4, reason = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
                if !waits {
                    let fresh = madops_base::ids::new_id();
                    let mut params = place_params();
                    params.push(Param::from(id.as_str()));
                    params.push(Param::from(fresh.as_str()));
                    db.execute("UPDATE campaign_targets SET id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
                    id = fresh;
                }
                id
            }
            None => {
                let id = madops_base::ids::new_id();
                insert_row(
                    db,
                    place,
                    &TARGET,
                    &obj(vec![
                        ("id", json!(id)),
                        ("campaign_id", json!(post_id)),
                        ("social_account_id", json!(account_id)),
                        ("status", json!(if waits { "waiting-reconnect" } else { "queued" })),
                        ("reason", reason.clone()),
                    ]),
                )
                .await?;
                id
            }
        };
        if !waits {
            enqueue_send(
                db,
                &EnqueueSend {
                    id,
                    module: SOCIAL_MODULE.into(),
                    channel: SOCIAL_CHANNEL.into(),
                    purpose: "marketing".into(),
                    after_seconds: Some(after),
                    reservation_id: None,
                    sender: kept_sender(field(post, "scheduled_by")),
                    contact_id: None,
                },
            )
            .await?;
        }
    }
    Ok(())
}

pub fn ask_person(ctx: &Ctx, accounts: &[Row]) -> Result<(), Error> {
    if !ctx.approved && ctx.not_by_a_person() {
        let names: Vec<String> = accounts.iter().map(|a| text(field(a, "name"))).collect();
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!("Publishing a social post to {} needs a person's approval.", names.join(", ")),
            count: None,
            cost: None,
            later: false,
        }));
    }
    Ok(())
}

pub async fn outside_agent_rule(ctx: &Ctx, nets: &SocialNets, accounts: &[Row]) -> Result<Option<String>, Error> {
    if !is_outside_agent(ctx) {
        return Ok(None);
    }
    let mut networks = Vec::new();
    for account in accounts {
        let network = nets.get(&text(field(account, "network"))).await?;
        if let Some(n) = &network
            && n.bool_fact("closedToOutsideAgents")
            && field(account, "own_credentials").as_bool() != Some(true)
        {
            return Err(closed_to_outside_agents(&n.label(), Some("publishing")).into());
        }
        networks.push(network);
    }
    let draft_only: Vec<String> = networks.iter().flatten().filter(|n| n.bool_fact("outsideAgentsDraftOnly")).map(|n| n.label()).collect();
    if draft_only.is_empty() {
        return Ok(None);
    }
    let mut labels: Vec<String> = Vec::new();
    for label in draft_only {
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    Ok(Some(format!("{} let outside agents only draft posts: the post stays a draft for a person to publish.", labels.join(", "))))
}


const COPY: CopyRule = CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts, not configuration.") };
const NOT_GONE: [&str; 3] = ["draft", "scheduled", "waiting-approval"];

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn time_of(value: &Value) -> Option<i64> {
    value.as_str().and_then(madops_base::js::date_parse)
}

fn iso_of(value: &Value) -> Option<String> {
    time_of(value).map(madops_base::json::iso_ms)
}

fn shift(at: &str, every: &str, n: i64, zone: &str) -> String {
    let tz = if wall_clock::is_time_zone(zone) { zone } else { "UTC" };
    let anchor = madops_base::js::date_parse(at).unwrap_or(0);
    let date = wall_clock::date_of(anchor, tz);
    let midnight = madops_base::js::date_parse(&format!("{}T00:00:00Z", date.as_str())).unwrap_or(0);
    let since_midnight = anchor + wall_clock::offset_at(anchor, tz) - midnight;
    let minutes = since_midnight.div_euclid(60_000);
    let time = format!("{:02}:{:02}", minutes.div_euclid(60), minutes % 60);
    let day = match every {
        "day" => wall_clock::add_days(date.as_str(), n),
        "week" => wall_clock::add_days(date.as_str(), 7 * n),
        _ => wall_clock::add_months(date.as_str(), if every == "year" { 12 } else { 1 } * n),
    };
    madops_base::json::iso_ms(wall_clock::instant_at(day.as_str(), &time, tz) + since_midnight % 60_000)
}

async fn same_repeat(db: &Db, place: &Place, post: &Row, at: &str, every: &str, count: i64, zone: &str) -> Result<Option<Vec<String>>, Error> {
    let Value::String(series) = field(post, "series_id") else { return Ok(None) };
    if time_of(field(post, "scheduled_at")).is_none() || time_of(field(post, "scheduled_at")) != madops_base::js::date_parse(at) {
        return Ok(None);
    }
    let mut params = place_params(place);
    params.push(Param::from(series.as_str()));
    params.push(Param::from(id_of(post).as_str()));
    let others = rows_of(
        &db.query(
            "SELECT id, scheduled_at FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'social' AND series_id = $3 AND id <> $4 AND deleted_at IS NULL ORDER BY scheduled_at, id",
            &params,
        )
        .await?,
    );
    let expected: Vec<String> = (0..(count - 1).max(0)).map(|i| shift(at, every, i + 1, zone)).collect();
    let found: Vec<String> = others.iter().map(|r| iso_of(field(r, "scheduled_at")).unwrap_or_default()).collect();
    Ok((found == expected).then(|| others.iter().map(id_of).collect()))
}

async fn later_occurrences(db: &Db, place: &Place, post: &Row) -> Result<Vec<Row>, Error> {
    let Value::String(series) = field(post, "series_id") else { return Ok(Vec::new()) };
    if time_of(field(post, "scheduled_at")).is_none() {
        return Ok(Vec::new());
    }
    let mut params = place_params(place);
    params.push(Param::from(series.as_str()));
    params.push(Param::from(id_of(post).as_str()));
    params.push(Param::array(&NOT_GONE.map(str::to_owned)));
    params.push(Param::from_value(field(post, "scheduled_at")));
    let mut found = rows_of(
        &db.query(
            "SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'social' AND series_id = $3 AND id <> $4 AND deleted_at IS NULL
       AND status = ANY ($5::text[]) AND scheduled_at IS NOT NULL AND (scheduled_at > $6 OR (scheduled_at = $6 AND id > $4))
     ORDER BY id FOR UPDATE",
            &params,
        )
        .await?,
    );
    found.sort_by(|a, b| time_of(field(a, "scheduled_at")).cmp(&time_of(field(b, "scheduled_at"))).then_with(|| if id_of(a) < id_of(b) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }));
    Ok(found)
}

fn series() -> Schema {
    z::object([
        ("id", ID.clone()),
        (
            "occurrences",
            z::array(z::object([("id", ID.clone()), ("scheduledAt", instant().nullable()), ("status", z::string())])).describe("Every post of the series not in the trash, by time: at most 60."),
        ),
    ])
    .nullable()
    .describe("The repeating series the post belongs to, null when it does not repeat (or was changed on its own, which takes it out of its series).")
}

async fn series_of(db: &Db, place: &Place, post: &Row) -> Result<Value, Error> {
    let Value::String(series) = field(post, "series_id") else { return Ok(Value::Null) };
    let mut params = place_params(place);
    params.push(Param::from(series.as_str()));
    let found = rows_of(
        &db.query(
            "SELECT id, scheduled_at, status FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'social' AND series_id = $3 AND deleted_at IS NULL ORDER BY scheduled_at NULLS LAST, id LIMIT 60",
            &params,
        )
        .await?,
    );
    let occurrences: Vec<Value> = found
        .iter()
        .map(|r| json!({ "id": id_of(r), "scheduledAt": iso_of(field(r, "scheduled_at")).map_or(Value::Null, Value::String), "status": text(field(r, "status")) }))
        .collect();
    Ok(json!({ "id": series, "occurrences": occurrences }))
}

#[derive(Clone, Default)]
struct PostChange {
    account_ids: Option<Vec<String>>,
    text: Option<String>,
    media: Option<Vec<Value>>,
    link: Option<Value>,
    first_comment: Option<Value>,
    versions: Option<Map<String, Value>>,
    notes: Option<String>,
    tags: Option<Vec<String>>,
    scheduled_at: Option<Value>,
}

fn unique(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

fn plan_change(before: &Row, change: &PostChange, detach: bool) -> Row {
    let current = content_of(before);
    let account_ids = change.account_ids.clone().unwrap_or_else(|| str_list(field(before, "account_ids")));
    let versions = match &change.versions {
        Some(v) => v.clone(),
        None => current.get("versions").and_then(Value::as_object).map(|v| v.iter().filter(|(id, _)| account_ids.contains(id)).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
    };
    let mut next = Map::new();
    next.insert("text".into(), change.text.clone().map_or_else(|| current["text"].clone(), Value::String));
    next.insert("media".into(), change.media.clone().map_or_else(|| current["media"].clone(), Value::Array));
    next.insert("link".into(), change.link.clone().unwrap_or_else(|| current["link"].clone()));
    next.insert("firstComment".into(), change.first_comment.clone().unwrap_or_else(|| current["firstComment"].clone()));
    next.insert("versions".into(), Value::Object(versions));
    if let Some(names) = current.get("valueNames") {
        next.insert("valueNames".into(), names.clone());
    }
    let next = Value::Object(next);
    let stored_ids = if field(before, "account_ids").is_null() { json!([]) } else { field(before, "account_ids").clone() };
    let content_changed = !same_stored(&next, &current) || !same_stored(&json!(account_ids), &stored_ids);
    let mut values = obj(vec![("content", next), ("account_ids", json!(account_ids))]);
    values.extend(reopened(before, content_changed));
    if let Some(notes) = &change.notes {
        values.insert("notes".into(), json!(notes));
    }
    if let Some(tags) = &change.tags {
        values.insert("tags".into(), json!(unique(tags)));
    }
    if let Some(at) = &change.scheduled_at {
        values.insert("scheduled_at".into(), at.clone());
    }
    if detach && content_changed && !field(before, "series_id").is_null() {
        values.insert("series_id".into(), Value::Null);
    }
    values
}

fn changed_on(before: &Row, change: &PostChange) -> PostChange {
    let current = content_of(before);
    let mut out = PostChange::default();
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    if let Some(ids) = &change.account_ids
        && !same_stored(&or_empty(field(before, "account_ids")), &json!(ids))
    {
        out.account_ids = Some(ids.clone());
    }
    if let Some(t) = &change.text
        && current["text"].as_str() != Some(t.as_str())
    {
        out.text = Some(t.clone());
    }
    if let Some(m) = &change.media
        && !same_stored(&current["media"], &json!(m))
    {
        out.media = Some(m.clone());
    }
    if let Some(l) = &change.link
        && *l != current["link"]
    {
        out.link = Some(l.clone());
    }
    if let Some(c) = &change.first_comment
        && *c != current["firstComment"]
    {
        out.first_comment = Some(c.clone());
    }
    if let Some(v) = &change.versions
        && !same_stored(&current["versions"], &Value::Object(v.clone()))
    {
        out.versions = Some(v.clone());
    }
    if let Some(n) = &change.notes
        && *n != text(field(before, "notes"))
    {
        out.notes = Some(n.clone());
    }
    if let Some(t) = &change.tags
        && !same_stored(&or_empty(field(before, "tags")), &json!(unique(t)))
    {
        out.tags = Some(t.clone());
    }
    out
}

async fn apply_change(ctx: &Ctx, db: &Db, place: &Place, before: &Row, values: &Row, ask_from: Option<&str>) -> Result<(Row, bool), Error> {
    let (row, changed) = change_row(ctx, db, place, &CAMPAIGN, before, values, false).await?;
    if !changed {
        return Ok((row, changed));
    }
    if field(&row, "status").as_str() == Some("waiting-approval") && field(before, "status").as_str() == Some("scheduled") {
        hold_targets(db, place, &id_of(&row)).await?;
        ctx.activity.event(BusinessEventInput::new("marketing.campaign.approval-needed-again", obj(vec![("campaignId", json!(id_of(&row)))])));
    }
    if field(before, "approval").as_str() == Some("approved") && field(&row, "approval").as_str() == Some("requested") {
        ask_again(ctx, db, place, &row, ask_from).await?;
    }
    if field(before, "approval").as_str() == Some("requested") && field(&row, "content_version") != field(before, "content_version") {
        refresh_client_review(ctx, db, place, &row).await?;
    }
    if field(&row, "status") != field(before, "status") || text(field(&row, "scheduled_at")) != text(field(before, "scheduled_at")) {
        watch_approval(db, &row, ctx.now()).await?;
    }
    Ok((row, changed))
}

async fn trash_unsent(ctx: &Ctx, db: &Db, place: &Place, before: &Row) -> Result<Row, Error> {
    let id = id_of(before);
    hold_targets(db, place, &id).await?;
    let mut params = place_params(place);
    params.push(Param::from(id.as_str()));
    db.execute("UPDATE campaign_targets SET status = 'cancelled', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = $3 AND status = 'pending'", &params).await?;
    let status = if field(before, "status").as_str() == Some("removed") { "removed" } else { "cancelled" };
    let (row, _) = change_row(ctx, db, place, &CAMPAIGN, before, &obj(vec![("status", json!(status)), ("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    watch_approval(db, &row, ctx.now()).await?;
    let mut data = obj(vec![("postId", json!(id_of(&row)))]);
    if field(before, "status").as_str() == Some("waiting-approval") {
        data.insert("attentionResolved".into(), json!(overdue_attention(&id_of(&row))));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.social-post.deleted", data));
    Ok(row)
}

fn with(answer: Value, key: &str, value: Value) -> Value {
    let mut out = answer.as_object().cloned().unwrap_or_default();
    out.insert(key.into(), value);
    Value::Object(out)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = draft_post(&ctx, db, &place, &DraftInput::from_input(&input)).await?;
    post_answer(db, &place, &row).await
}

fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().map(text).collect())
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = text(input.get("id").unwrap_or(&Value::Null));
    let before = locked_campaign_series(db, &place, &id, Some("social")).await?;
    let touches_content = ["accountIds", "groupId", "text", "media", "link", "firstComment", "versions", "scheduledAt"].iter().any(|k| input.get(*k).is_some());
    if field(&before, "outside").as_bool() == Some(true) && touches_content {
        return Err(invalid("id", "Posts made directly on the network are read-only here; only their notes and tags change.").into());
    }
    let gone = matches!(field(&before, "status").as_str(), Some("published" | "partly-published" | "publishing" | "removed" | "cancelled"));
    if gone && touches_content {
        return Err(invalid("id", "This post has gone out already; publishing cannot be undone. Delete it to ask the network to remove it.").into());
    }
    let account_ids = chosen_accounts(db, &place, strings_of(&input, "accountIds").as_deref(), input.get("groupId").and_then(Value::as_str)).await?;
    let version_ids = account_ids.clone().unwrap_or_else(|| str_list(field(&before, "account_ids")));
    let versions = versions_of(&ctx, input.get("versions").and_then(Value::as_object), &version_ids).await?;
    let media = resolve_media(&ctx, input.get("media").and_then(Value::as_array), "media").await?;
    let change = PostChange {
        account_ids,
        text: input.get("text").and_then(Value::as_str).map(str::to_owned),
        media,
        link: input.get("link").cloned(),
        first_comment: input.get("firstComment").cloned(),
        versions,
        notes: input.get("notes").and_then(Value::as_str).map(str::to_owned),
        tags: strings_of(&input, "tags"),
        scheduled_at: None,
    };
    let series_scope = input.get("series").and_then(Value::as_str).unwrap_or("this").to_owned();
    let series_id = field(&before, "series_id").as_str().map(str::to_owned);
    let ask_from = match &series_id {
        None => None,
        Some(series) => {
            let mut params = place_params(&place);
            params.push(Param::from(series.as_str()));
            let first = db.query("SELECT id FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND series_id = $3 ORDER BY scheduled_at NULLS LAST, id LIMIT 1", &params).await?.first().map(row_of);
            Some(first.map_or_else(|| series.clone(), |r| id_of(&r)))
        }
    };
    let later = if series_scope == "following" && !gone { later_occurrences(db, &place, &before).await? } else { Vec::new() };
    let theirs = changed_on(&before, &change);
    let mut first_change = change.clone();
    first_change.scheduled_at = input.get("scheduledAt").cloned();
    let mut plans: Vec<(Row, Row)> = vec![(before.clone(), plan_change(&before, &first_change, series_scope == "this"))];
    for post in later {
        let values = plan_change(&post, &theirs, false);
        plans.push((post, values));
    }
    if plans.len() > 1 {
        let mut asks = false;
        for (post, values) in &plans {
            if sending_ask(&ctx, &CAMPAIGN, post, values)?.is_some() {
                asks = true;
                break;
            }
        }
        if asks {
            let changing: Vec<&(Row, Row)> = plans.iter().filter(|(post, values)| values.iter().any(|(column, value)| !same_stored(field(post, column), value))).collect();
            let words = js_slice(&text(&content_of(&before)["text"]), 0, Some(200));
            let when = |p: &Row| iso_of(field(p, "scheduled_at")).unwrap_or_else(|| "no time".into());
            let times: Vec<String> = changing.iter().map(|(post, _)| when(post)).collect();
            return Err(Error::NeedsPerson(NeedsPerson {
                kind: SensitiveKind::BulkSend,
                message: format!(
                    "Changing the repeating post{} for its whole series from {} on: {} posts that go out on their own ({}) change the same way. It needs a person's approval, as scheduling them does.",
                    if words.is_empty() { String::new() } else { format!(" \"{words}\"") },
                    when(&before),
                    changing.len(),
                    times.join(", ")
                ),
                count: Some(changing.len() as u64),
                cost: None,
                later: false,
            }));
        }
    }
    let waited = if series_scope == "this" && series_id.is_some() && field(&before, "approval").as_str() == Some("requested") {
        match waiting_request(db, &place, &id_of(&before), true).await? {
            Some(r) => Some(r),
            None => series_request(db, &place, &before, false).await?,
        }
    } else {
        None
    };
    let (first_row, first_changed) = apply_change(&ctx, db, &place, &before, &plans[0].1, ask_from.as_deref()).await?;
    if let Some(series) = &series_id
        && field(&first_row, "series_id").is_null()
    {
        let waited_on: Vec<Row> = waited.into_iter().collect();
        keep_decidable(&ctx, db, &place, Some(series), std::slice::from_ref(&first_row), &waited_on).await?;
    }
    let mut also_changed: Vec<String> = Vec::new();
    for (post, values) in plans.iter().skip(1) {
        let (_, changed) = apply_change(&ctx, db, &place, post, values, ask_from.as_deref()).await?;
        if changed {
            also_changed.push(id_of(post));
        }
    }
    let changed_any = first_changed || !also_changed.is_empty();
    let answer = with(post_answer(db, &place, &first_row).await?, "alsoChanged", json!(also_changed));
    Ok(if changed_any { answer } else { kept(&ctx, answer) })
}

async fn validate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let post = live_campaign(db, &place, &text(input.get("id").unwrap_or(&Value::Null)), false, Some("social")).await?;
    let accounts = accounts_here(db, &place, &str_list(field(&post, "account_ids"))).await?;
    let ids: Vec<String> = accounts.iter().map(id_of).collect();
    let takers = comment_takers(&nets, &accounts).await?;
    let filled = filled_post(&ctx, &content_of(&post), &ids, None, Some(&takers)).await?;
    let mut problems = filled.problems;
    problems.extend(check_post(&filled.content, &accounts, &nets).await?);
    if accounts.is_empty() {
        problems.insert(0, json!({ "accountId": null, "path": "accountIds", "message": "Choose at least one social account." }));
    }
    Ok(json!({ "ok": problems.is_empty(), "problems": problems }))
}

async fn go_live(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, before: &Row, at: &str, tool: &str) -> Result<(Row, Option<String>), Error> {
    let accounts = accounts_here(db, place, &str_list(field(before, "account_ids"))).await?;
    if accounts.is_empty() {
        return Err(invalid("accountIds", "Choose at least one social account before scheduling.").into());
    }
    let ids: Vec<String> = accounts.iter().map(id_of).collect();
    let takers = comment_takers(nets, &accounts).await?;
    let filled = filled_post(ctx, &content_of(before), &ids, None, Some(&takers)).await?;
    let mut problems = filled.problems.clone();
    problems.extend(check_post(&filled.content, &accounts, nets).await?);
    if !problems.is_empty() {
        let message_of = |p: &Value| text(p.get("message").unwrap_or(&Value::Null));
        let words: Vec<String> = problems.iter().map(message_of).collect();
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("The post cannot be scheduled: {}", words.join(" ")))
            .with_fields(problems.iter().map(|p| FieldProblem::new(text(p.get("path").unwrap_or(&Value::Null)), message_of(p))).collect())
            .into());
    }
    if let Some(draft_only) = outside_agent_rule(ctx, nets, &accounts).await? {
        return Ok((before.clone(), Some(draft_only)));
    }
    ask_person(ctx, &accounts)?;
    if field(before, "status").as_str() == Some("scheduled") {
        hold_targets(db, place, &id_of(before)).await?;
    }
    let approval = field(before, "approval").as_str().unwrap_or_default().to_owned();
    let waiting = approval == "requested" || approval == "rejected";
    let kept_names = content_of(before).get("valueNames").cloned().unwrap_or_else(|| json!({}));
    let mut values = Map::new();
    if !filled.value_names.is_empty() && !same_stored(&kept_names, &Value::Object(filled.value_names.clone())) {
        let mut content = field(before, "content").as_object().cloned().unwrap_or_default();
        content.insert("valueNames".into(), Value::Object(filled.value_names.clone()));
        values.insert("content".into(), Value::Object(content));
    }
    values.insert("status".into(), json!(if waiting { "waiting-approval" } else { "scheduled" }));
    values.insert("scheduled_at".into(), json!(at));
    values.insert("scheduled_by".into(), serde_json::to_value(scheduled_by(&ctx.tenant, tool)).unwrap_or(Value::Null));
    if approval == "rejected" {
        values.insert("approval".into(), json!("requested"));
    }
    let (row, _) = change_row(ctx, db, place, &CAMPAIGN, before, &values, false).await?;
    if approval == "rejected" {
        ask_again(ctx, db, place, &row, None).await?;
    }
    if !waiting {
        queue_post(db, place, &row, ctx.now(), None).await?;
    }
    watch_approval(db, &row, ctx.now()).await?;
    ctx.activity.event(BusinessEventInput::new(
        if waiting { "marketing.social-post.waiting-approval" } else { "marketing.social-post.scheduled" },
        obj(vec![("postId", json!(id_of(&row))), ("scheduledAt", json!(at))]),
    ));
    Ok((row, None))
}

async fn schedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let id = text(input.get("id").unwrap_or(&Value::Null));
    let at = text(input.get("at").unwrap_or(&Value::Null));
    let repeat = input.get("repeat").filter(|r| r.is_object()).map(|r| (text(r.get("every").unwrap_or(&Value::Null)), number(r.get("count").unwrap_or(&Value::Null)) as i64));
    let before = live_campaign(db, &place, &id, true, Some("social")).await?;
    if field(&before, "outside").as_bool() == Some(true) {
        return Err(invalid("id", "Posts made directly on the network are read-only here.").into());
    }
    if !matches!(field(&before, "status").as_str(), Some("draft" | "scheduled" | "waiting-approval" | "failed")) {
        return Err(invalid("id", "This post has gone out already; publishing cannot be undone.").into());
    }
    if madops_base::js::date_parse(&at).is_some_and(|t| t < ctx.now() - 60_000) {
        return Err(invalid("at", "That time has passed; choose a later one, or publish it now.").into());
    }
    if let Some((every, count)) = &repeat
        && field(&before, "series_id").is_string()
    {
        let zone = zone_here(&ctx).await?;
        if let Some(same) = same_repeat(db, &place, &before, &at, every, *count, &zone).await? {
            let post = post_answer(db, &place, &before).await?;
            return Ok(kept(&ctx, json!({ "post": post, "repeats": same, "note": null })));
        }
        return Err(invalid("repeat", "This post already repeats as part of a series. Change the series from one of its posts, or delete its later posts, before repeating it again.").into());
    }
    if field(&before, "status").as_str() == Some("scheduled") && time_of(field(&before, "scheduled_at")).is_some() && time_of(field(&before, "scheduled_at")) == madops_base::js::date_parse(&at) && repeat.is_none() {
        let post = post_answer(db, &place, &before).await?;
        return Ok(kept(&ctx, json!({ "post": post, "repeats": [], "note": null })));
    }
    let (done, draft_only) = go_live(&ctx, db, &place, &nets, &before, &at, "social.posts.schedule").await?;
    if let Some(note) = draft_only {
        let post = post_answer(db, &place, &before).await?;
        return Ok(kept(&ctx, json!({ "post": post, "repeats": [], "note": note })));
    }
    let mut repeats: Vec<String> = Vec::new();
    if let Some((every, count)) = &repeat {
        let before_id = id_of(&before);
        let mut params = place_params(&place);
        params.push(Param::from(before_id.as_str()));
        let named = db.query("SELECT id FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND series_id = $3 AND id <> $3 LIMIT 1", &params).await?;
        let series_id = if named.is_empty() { before_id.clone() } else { madops_base::ids::new_id() };
        params.push(Param::from(series_id.as_str()));
        db.execute("UPDATE campaigns SET series_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        let zone = zone_here(&ctx).await?;
        for n in 1..*count {
            let at_n = shift(&at, every, n, &zone);
            let copy = insert_row(
                db,
                &place,
                &CAMPAIGN,
                &obj(vec![
                    ("id", json!(madops_base::ids::new_id())),
                    ("type", json!("social")),
                    ("status", field(&done, "status").clone()),
                    ("scheduled_at", json!(at_n)),
                    ("content", field(&done, "content").clone()),
                    ("content_version", field(&done, "content_version").clone()),
                    ("account_ids", field(&done, "account_ids").clone()),
                    ("tags", field(&done, "tags").clone()),
                    ("notes", field(&done, "notes").clone()),
                    ("approval", field(&done, "approval").clone()),
                    ("approved_version", field(&done, "approved_version").clone()),
                    ("series_id", json!(series_id)),
                    ("scheduled_by", field(&done, "scheduled_by").clone()),
                    ("created_by", json!(principal_of(&ctx))),
                ]),
            )
            .await?;
            log_change(&ctx, &CAMPAIGN, None, &copy);
            if field(&copy, "status").as_str() == Some("scheduled") {
                queue_post(db, &place, &copy, ctx.now(), None).await?;
            }
            watch_approval(db, &copy, ctx.now()).await?;
            repeats.push(id_of(&copy));
        }
    }
    let fresh = live_campaign(db, &place, &id_of(&before), false, None).await?;
    let post = post_answer(db, &place, &fresh).await?;
    Ok(json!({ "post": post, "repeats": repeats, "note": null }))
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let before = live_campaign(db, &place, &text(input.get("id").unwrap_or(&Value::Null)), true, Some("social")).await?;
    if field(&before, "outside").as_bool() == Some(true) {
        return Err(invalid("id", "Posts made directly on the network are read-only here.").into());
    }
    if let Some(wanted_in) = strings_of(&input, "accountIds") {
        let failed: Vec<String> = targets_of(db, &place, &id_of(&before), false).await?.iter().filter(|t| field(t, "status").as_str() == Some("failed")).map(|t| text(field(t, "social_account_id"))).collect();
        let wanted: Vec<String> = wanted_in.into_iter().filter(|id| failed.contains(id)).collect();
        if wanted.is_empty() {
            let post = post_answer(db, &place, &before).await?;
            return Ok(kept(&ctx, json!({ "post": post, "note": "Nothing failed on those accounts." })));
        }
        let accounts = accounts_here(db, &place, &wanted).await?;
        if let Some(note) = outside_agent_rule(&ctx, &nets, &accounts).await? {
            let post = post_answer(db, &place, &before).await?;
            return Ok(kept(&ctx, json!({ "post": post, "note": note })));
        }
        ask_person(&ctx, &accounts)?;
        let values = obj(vec![("status", json!("publishing")), ("scheduled_by", serde_json::to_value(scheduled_by(&ctx.tenant, "social.posts.publish")).unwrap_or(Value::Null))]);
        let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &before, &values, false).await?;
        queue_post(db, &place, &row, ctx.now(), Some(&wanted)).await?;
        let post = post_answer(db, &place, &row).await?;
        return Ok(json!({ "post": post, "note": null }));
    }
    if !matches!(field(&before, "status").as_str(), Some("draft" | "scheduled" | "waiting-approval" | "failed")) {
        let post = post_answer(db, &place, &before).await?;
        return Ok(kept(&ctx, json!({ "post": post, "note": null })));
    }
    let (_, draft_only) = go_live(&ctx, db, &place, &nets, &before, &madops_base::json::iso_ms(ctx.now()), "social.posts.publish").await?;
    if let Some(note) = draft_only {
        let post = post_answer(db, &place, &before).await?;
        return Ok(kept(&ctx, json!({ "post": post, "note": note })));
    }
    let fresh = live_campaign(db, &place, &id_of(&before), false, None).await?;
    let post = post_answer(db, &place, &fresh).await?;
    Ok(json!({ "post": post, "note": null }))
}

#[derive(Clone)]
struct RemoveAsk {
    target: String,
    account_id: String,
    network: Net,
    token: String,
    ref_: String,
    post_id: String,
}

async fn note_request(db: &Db, place: &Place, series_id: Option<&str>, post: &Row, waited_on: &mut Vec<Row>) -> Result<(), Error> {
    if series_id.is_none() || field(post, "approval").as_str() != Some("requested") {
        return Ok(());
    }
    let request = match waiting_request(db, place, &id_of(post), true).await? {
        Some(r) => Some(r),
        None => series_request(db, place, post, false).await?,
    };
    if let Some(request) = request {
        waited_on.push(request);
    }
    Ok(())
}

async fn following(ctx: &Ctx, db: &Db, place: &Place, scope: &str, series_id: Option<&str>, before: &Row, gone: &mut Vec<Row>, waited_on: &mut Vec<Row>) -> Result<Vec<String>, Error> {
    if scope != "following" {
        return Ok(Vec::new());
    }
    let later = later_occurrences(db, place, before).await?;
    for occurrence in &later {
        note_request(db, place, series_id, occurrence, waited_on).await?;
        gone.push(trash_unsent(ctx, db, place, occurrence).await?);
    }
    Ok(later.iter().map(id_of).collect())
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let id = text(input.get("id").unwrap_or(&Value::Null));
    let scope = input.get("series").and_then(Value::as_str).unwrap_or_default().to_owned();
    let (asks, before, series_id, mut gone, mut waited_on) = {
        let db = db_of(&ctx)?;
        let before = locked_campaign_series(db, &place, &id, Some("social")).await?;
        let series_id = field(&before, "series_id").as_str().map(str::to_owned);
        let mut gone: Vec<Row> = Vec::new();
        let mut waited_on: Vec<Row> = Vec::new();
        note_request(db, &place, series_id.as_deref(), &before, &mut waited_on).await?;
        let targets = targets_of(db, &place, &id_of(&before), true).await?;
        if targets.iter().any(|t| field(t, "status").as_str() == Some("unknown") || (field(t, "status").as_str() == Some("published") && field(t, "external_id").is_null())) {
            return Err(invalid("id", "The network has not returned a post ID for every delivery. Check the connected accounts and remove any public copy there. The post stays in the planner.").into());
        }
        let live: Vec<&Row> = targets.iter().filter(|t| field(t, "status").as_str() == Some("published") && !field(t, "external_id").is_null()).collect();
        let outside_post = field(&before, "outside").as_bool() == Some(true);
        if live.is_empty() && !outside_post {
            let also_deleted = following(&ctx, db, &place, &scope, series_id.as_deref(), &before, &mut gone, &mut waited_on).await?;
            let row = trash_unsent(&ctx, db, &place, &before).await?;
            gone.push(row.clone());
            keep_decidable(&ctx, db, &place, series_id.as_deref(), &gone, &waited_on).await?;
            return Ok(with(post_answer(db, &place, &row).await?, "alsoDeleted", json!(also_deleted)));
        }
        if outside_post && !field(&before, "external_id").is_null() {
            return Err(invalid("id", "Posts made directly on the network are read-only here; remove them on the network.").into());
        }
        let mut asks: Vec<RemoveAsk> = Vec::new();
        for t in live {
            let account = accounts_here(db, &place, &[text(field(t, "social_account_id"))]).await?.into_iter().next();
            let network = match &account {
                Some(a) => nets.get(&text(field(a, "network"))).await?,
                None => None,
            };
            let token = match &account {
                Some(a) => match field(a, "token_secret_id") {
                    Value::String(secret) => secrets::get(db, secret, SOCIAL_TOKEN).await?,
                    _ => None,
                },
                None => None,
            };
            let (Some(account), Some(network), Some(token)) = (account.clone(), network, token) else {
                let name = account.as_ref().map_or_else(|| "Its account".to_owned(), |a| text(field(a, "name")));
                return Err(invalid("id", format!("{name} is not connected now; connect it again to remove the post from the network.")).into());
            };
            asks.push(RemoveAsk { target: id_of(t), account_id: id_of(&account), network, token, ref_: text(field(&account, "external_ref")), post_id: text(field(t, "external_id")) });
        }
        (asks, before, series_id, gone, waited_on)
    };
    let sent = asks.clone();
    outside(&ctx, again(OutsideAgain::ChecksFirst), move || async move {
        for a in sent {
            let answer = a.network.call("remove", vec![json!(a.token), json!(a.ref_), json!(a.post_id)]).await?;
            if !madops_base::js::truthy(answer.get("ok").unwrap_or(&Value::Null)) && !madops_base::js::truthy(answer.get("gone").unwrap_or(&Value::Null)) {
                return Err(invalid("id", format!("{} refused to remove the post: {}", a.network.label(), text(answer.get("reason").unwrap_or(&Value::Null)))).into());
            }
        }
        Ok(Value::Null)
    })
    .await?;
    let db = db_of(&ctx)?;
    let now = live_campaign(db, &place, &id, true, Some("social")).await?;
    let after = targets_of(db, &place, &id_of(&now), true).await?;
    for a in &asks {
        if let Some(t) = after.iter().find(|x| id_of(x) == a.target) {
            change_row(&ctx, db, &place, &TARGET, t, &obj(vec![("status", json!("removed"))]), false).await?;
        }
        ctx.activity.event(BusinessEventInput::new(
            "marketing.social-post.attention-cleared",
            obj(vec![("postId", json!(id_of(&now))), ("attentionResolved", json!(comment_failed_key(&id_of(&now), &a.account_id)))]),
        ));
    }
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &now, &obj(vec![("status", json!("removed"))]), false).await?;
    ctx.activity.event(BusinessEventInput::new("marketing.social-post.removed", obj(vec![("postId", json!(id_of(&row)))])));
    let also_deleted = following(&ctx, db, &place, &scope, series_id.as_deref(), &before, &mut gone, &mut waited_on).await?;
    gone.push(row.clone());
    keep_decidable(&ctx, db, &place, series_id.as_deref(), &gone, &waited_on).await?;
    Ok(with(post_answer(db, &place, &row).await?, "alsoDeleted", json!(also_deleted)))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_campaign(db, &place, &text(input.get("id").unwrap_or(&Value::Null)), false, Some("social")).await?;
    let answer = post_answer(db, &place, &row).await?;
    let request = approval_request_of(&ctx, db, &place, &id_of(&row)).await?;
    let series = series_of(db, &place, &row).await?;
    Ok(with(with(answer, "approvalRequest", request), "series", series))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let approver = match approver_of(&ctx, input.get("approver").unwrap_or(&Value::Null)) {
        Approver::Nobody => return Ok(json!({ "posts": [] })),
        Approver::Anyone => Value::Null,
        Approver::User(id) => json!(id),
    };
    let value = |key: &str| Param::from_value(input.get(key).unwrap_or(&Value::Null));
    let mut params = place_params(&place);
    params.extend([value("from"), value("to"), value("accountId"), value("status"), value("outside")]);
    params.push(Param::from_value(&input.get("limit").cloned().unwrap_or(json!(100))));
    params.push(value("approval"));
    params.push(Param::from_value(&approver));
    let sql = format!(
        "SELECT * FROM campaigns c WHERE sub_account_id = $1 AND account_id = $2 AND type = 'social' AND deleted_at IS NULL
           AND ($3::timestamptz IS NULL OR coalesce(scheduled_at, published_at, created_at) >= $3)
           AND ($4::timestamptz IS NULL OR coalesce(scheduled_at, published_at, created_at) < $4)
           AND ($5::uuid IS NULL OR $5 = ANY (account_ids))
           AND ($6::text IS NULL OR status = $6)
           AND ($7::boolean IS NULL OR outside = $7)
           AND ($9::text IS NULL OR approval = $9)
           AND {}
         ORDER BY coalesce(scheduled_at, published_at, created_at), id LIMIT $8",
        waits_for("$10")
    );
    let found = rows_of(&db.query(&sql, &params).await?);
    let mut out = Vec::new();
    for row in &found {
        out.push(post_answer(db, &place, row).await?);
    }
    Ok(json!({ "posts": out }))
}

async fn sync_now(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let account_id = input.get("accountId").and_then(Value::as_str).map(str::to_owned);
    let (accounts, asks) = {
        let first = db_of(&ctx)?;
        let found = match &account_id {
            None => rows_of(
                &first
                    .query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status = 'connected' ORDER BY id", &place_params(&place))
                    .await?,
            ),
            Some(id) => accounts_here(first, &place, std::slice::from_ref(id)).await?,
        };
        let mut accounts = Vec::new();
        for account in found {
            let network = nets.get(&text(field(&account, "network"))).await?;
            let label = network.as_ref().map_or_else(|| text(field(&account, "network")), Net::label);
            let closed = network.as_ref().is_some_and(|n| n.bool_fact("closedToOutsideAgents"));
            let own = field(&account, "own_credentials").as_bool() == Some(true);
            let held = hold_outside_agents(&ctx, &label, closed, own, Some("its posts"));
            if account_id.is_some() {
                held?;
                accounts.push(account);
            } else if held.is_ok() {
                accounts.push(account);
            }
        }
        let mut asks = Vec::new();
        for account in &accounts {
            if let Some(ask) = posts_ask(first, &nets, account).await? {
                asks.push(ask);
            }
        }
        (accounts, asks)
    };
    let answers = if asks.is_empty() { json!({}) } else { outside(&ctx, again(OutsideAgain::Reads), move || read_posts(asks)).await? };
    let db = db_of(&ctx)?;
    let (mut captured, mut updated, mut removed) = (0, 0, 0);
    for account in &accounts {
        let Some(now) = load_row(db, &place, &ACCOUNT, &id_of(account), true).await? else { continue };
        let got = sync_account(&ctx, db, &place, &nets, &now, answers.get(id_of(account)), false).await?;
        captured += got.captured;
        updated += got.updated;
        removed += got.removed;
    }
    let total = json!({ "captured": captured, "updated": updated, "removed": removed });
    Ok(if ctx.activity.recorded() { total } else { kept(&ctx, total) })
}

pub fn post_tools() -> Vec<Tool> {
    let post_input = || {
        vec![
            ("text", z::string().max(10_000).optional()),
            ("media", z::array(media_item()).max(20).optional()),
            ("link", z::string().regex("^https?:\\/\\/", Some("An http or https address.")).max(2000).nullable().optional()),
            ("firstComment", z::string().max(2200).nullable().optional()),
            (
                "versions",
                z::record(ID.clone(), version()).optional().describe("Each account's tailored version, by social account id: its own text, media, first comment or its network's own settings (options)."),
            ),
            ("notes", post_notes().optional().describe("Internal notes: they stay on the post and are never published.")),
            ("tags", z::array(post_tag()).max(50).optional()),
            ("scheduledAt", instant().nullable().optional().describe("The time it is planned for, while it is a draft; social.posts.schedule sets it to go.")),
        ]
    };
    let series_scope = || z::enumeration(&["this", "following"]);
    let mut create_input = vec![("accountIds", z::array(ID.clone()).max(50).optional()), ("groupId", ID.clone().optional())];
    create_input.extend(post_input());
    let mut update_input = vec![("id", ID.clone()), ("accountIds", z::array(ID.clone()).max(50).optional()), ("groupId", ID.clone().optional())];
    update_input.extend(post_input());
    update_input.push((
        "series",
        series_scope()
            .optional()
            .describe("On a repeating post: 'this' (the default) changes this post alone, taking it out of its series when what it sends changes; 'following' changes it and every later post of its series not yet gone."),
    ));
    let bulk_send = || Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) });
    vec![
        record_tool(Tool {
            name: "social.posts.create",
            title: "Draft a social post",
            description: "Drafts a social post for one or more social accounts (or a group of them): text, images or video from the media library, a link and a first comment, with each account's version tailored where it differs. Internal notes stay on the post and are never published. It is a draft until scheduled; social.posts.validate checks each version against its network's rules.",
            input: z::object(create_input),
            output: social_post(),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MARKETING, action: RoleAction::Create },
            copy: COPY,
            examples: vec![json!({ "text": "Our new menu is out!" }), json!({ "accountIds": [EXAMPLE_ID], "text": "Open late on Fridays.", "notes": "check price with client" })],
            includes: vec![MEDIA_READ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.update",
            title: "Change a social post",
            description: "Changes a post that has not gone yet: its accounts, text, media, link, first comment, tailored versions, notes, tags or planned time. A change to what goes out after the post was approved asks for approval again, and it is not published at its time until approved. An internal agent's change to what a scheduled post says, where or when waits for a person, as scheduling it does. A post made directly on its network is read-only here but for notes and tags. On a repeating post, series 'following' makes the same change to every later post of its series not yet gone, only in the fields it changes on this post, so each keeps its own of the rest (alsoChanged names them; their times stay), in one Activity log entry; an internal agent's such change asks a person once, naming the whole series and how many posts change, and a change after approval asks the approvers once for the series; changed alone (series 'this', the default), a change to what it sends takes the post out of its series, so a later change to the series passes it by; one waiting for approval then waits on a request of its own to the same approvers, who are told of its change, and the series' posts that waited on its request keep that request.",
            input: z::object(update_input),
            output: social_post().extend([("alsoChanged", z::array(ID.clone()).describe("The series' later posts the same change reached (series 'following')."))]),
            tables: vec!["campaigns", "campaign_targets", "campaign_approvals"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MARKETING, action: RoleAction::Edit },
            copy: COPY,
            examples: vec![
                json!({ "id": EXAMPLE_ID, "text": "Our new spring menu is out!" }),
                json!({ "id": EXAMPLE_ID, "notes": "client asked for a softer tone", "tags": ["spring"] }),
                json!({ "id": EXAMPLE_ID, "text": "Fresh bread every Monday from 7.", "series": "following" }),
            ],
            includes: vec![MEDIA_READ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.validate",
            title: "Check a post against its networks' rules",
            description: "Checks each account's version of a post against its network's rules (length, media kind, count, size and video length), with the Sub-account's custom values filled in as they will go out: each problem names the account and the limit, or one of a post's merge fields with nothing to fill it (a custom value this Sub-account does not hold, business hours or a phone it has none of); other words between double braces go out as written. A post with problems cannot be scheduled.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("ok", z::boolean()), ("problems", z::array(problem()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MARKETING, action: RoleAction::View },
            copy: COPY,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: POST_VALUE_READS.to_vec(),
            handler: handler(validate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: SCHEDULE_TOOL,
            title: "Schedule a social post",
            description: "Schedules a post for a time, or repeats it (every day, week, month or year, so many times, at the same time of day in the Sub-account's time zone: each occurrence its own post on the calendar at its own time, all of one series, which social.posts.update and social.posts.delete change or delete from one occurrence on with series 'following'). At its time each account's version goes out on its own, with its own result and link. A post with problems against its networks' rules (its custom values filled in as they will go out) or a custom value or business field with nothing to fill it is refused, naming them; one waiting for approval waits at its time, and its occurrences wait on its one request: deciding it decides them all. A post already part of a series is not repeated again. An internal agent's schedule needs a person's approval; some networks let outside agents only draft, and business profiles are closed to them.",
            input: z::object([
                ("id", ID.clone()),
                ("at", instant()),
                ("repeat", z::object([("every", z::enumeration(&["day", "week", "month", "year"])), ("count", z::number().int().gte(2).lte(52))]).optional()),
            ]),
            output: z::object([("post", social_post()), ("repeats", z::array(ID.clone())), ("note", z::string().nullable())]),
            tables: vec!["campaigns", "campaign_targets", "campaign_approvals"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Take it back to a draft with social.posts.update before its time, or delete it; once published it cannot be undone."),
            sensitive: bulk_send(),
            permission: Permission { module: MARKETING, action: RoleAction::Publish },
            copy: COPY,
            examples: vec![json!({ "id": EXAMPLE_ID, "at": "2027-01-19T09:00:00.000Z" }), json!({ "id": EXAMPLE_ID, "at": "2027-01-18T09:00:00.000Z", "repeat": { "every": "week", "count": 4 } })],
            includes: vec!["settings.get", POST_VALUE_READS[0], POST_VALUE_READS[1]],
            handler: handler(schedule),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.publish",
            title: "Publish a social post now",
            description: "Publishes a post now: each account's version goes out on its own. With accountIds, only those accounts go again (a retry of the ones that failed). Publishing cannot be undone. An internal agent's publish needs a person's approval; some networks let outside agents only draft (the post stays a draft for a person, and the answer names the network's rule), and business profiles are closed to them.",
            input: z::object([("id", ID.clone()), ("accountIds", z::array(ID.clone()).max(50).optional())]),
            output: z::object([("post", social_post()), ("note", z::string().nullable())]),
            tables: vec!["campaigns", "campaign_targets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Publishing cannot be undone; delete the post to ask the network to remove it."),
            sensitive: bulk_send(),
            permission: Permission { module: MARKETING, action: RoleAction::Publish },
            copy: COPY,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: POST_VALUE_READS.to_vec(),
            handler: handler(publish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.delete",
            title: "Delete a social post",
            description: "Deletes a post: one not yet gone is taken off the calendar and nothing goes; a published one is removed from each network (the network is asked to remove it) and shows as removed. On a repeating post, series 'following' also takes every later post of its series not yet gone off the calendar (alsoDeleted names them), so the series stops there; the posts that went stay. The series' posts still waiting for approval on a request a deleted post held keep that request. Logged with who deleted it; it cannot be undone.",
            input: z::object([
                ("id", ID.clone()),
                ("series", series_scope().optional().describe("On a repeating post: 'this' (the default) deletes this post alone; 'following' deletes it and every later post of its series not yet gone.")),
            ]),
            output: social_post().extend([("alsoDeleted", z::array(ID.clone()).describe("The series' later posts taken off the calendar with it (series 'following')."))]),
            tables: vec!["campaigns", "campaign_targets", "campaign_approvals"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A deleted post cannot be brought back; draft it again."),
            permission: Permission { module: MARKETING, action: RoleAction::Delete },
            copy: COPY,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.get",
            title: "Read a social post",
            description: "One social post with each account's version, its result and link per account, notes, approval (with its open request, who may approve it, or else the last one decided), figures, and the repeating series it belongs to with each of its posts' time and status.",
            input: z::object([("id", ID.clone())]),
            output: social_post().extend([("approvalRequest", approval_request()), ("series", series())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MARKETING, action: RoleAction::View },
            copy: COPY,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.list",
            title: "List social posts",
            description: "Social posts, by time: those planned, scheduled, published from here and made directly on the networks, by account, status, made outside the app, or approval (approval requested, or approver me: those whose open request waits for the calling User). At most 200 a page.",
            input: z::object([
                ("from", instant().optional()),
                ("to", instant().optional()),
                ("accountId", ID.clone().optional()),
                ("status", z::string().optional()),
                ("outside", z::query_boolean().optional()),
                ("approval", approval_state().optional().describe("Only posts whose approval is in this state; requested lists those waiting for a decision.")),
                ("approver", approver_me().optional()),
                ("limit", z::coerce_number().int().gte(1).lte(200).optional()),
            ]),
            output: z::object([("posts", z::array(social_post()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MARKETING, action: RoleAction::View },
            copy: COPY,
            examples: vec![json!({}), json!({ "outside": true })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "social.posts.sync",
            title: "Read a social account's posts now",
            description: "Reads the posts of one connected social account (or every one) at its network now, as the 15-minute read does: posts made directly on the network join the calendar as published outside the app, figures update, and removed posts show as removed.",
            input: z::object([("accountId", ID.clone().optional())]),
            output: z::object([("captured", z::number().int()), ("updated", z::number().int()), ("removed", z::number().int())]),
            tables: vec!["campaigns", "campaign_targets", "social_accounts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What the network holds stands; its next read changes it."),
            permission: Permission { module: MARKETING, action: RoleAction::View },
            copy: COPY,
            examples: vec![json!({})],
            handler: handler(sync_now),
            ..Tool::default()
        }),
    ]
}
