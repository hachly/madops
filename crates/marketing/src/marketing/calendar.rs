// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::record::access::require_right;
use madops_base::record::schemas::{ID, list_param};
use madops_base::record::{EXAMPLE_ID, db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::ads::asked_change::{Ask, ask_clients, changed as changed_clients};
use crate::marketing::ads::levels::{AD_SET, at_network_row, live_ad_statuses, schedule_onto_ads, settled};
use crate::marketing::approval_state::{Approver, approval_request, approval_request_of, approver_me, approver_of, overdue_attention, waits_for};
use crate::marketing::common::{approval_state, campaign_status, content_of, instant, live_campaign, sent_to_schema, zone_here};
use crate::marketing::dispatch::change_post;
use crate::marketing::email_campaigns::{live_email_statuses, sent_to, unsent_again};
use crate::marketing::email_sends::{SEND_TOOL, asks_client_again, unschedule};
use crate::objects::{Row, change_row, field, id_of, iso_or_null, js_slice, load_row, obj, row_of, rows_of, str_list, text};

const SENT: [&str; 6] = ["publishing", "published", "partly-published", "sending", "sent", "paused"];

pub fn item_out(row: &Row) -> Value {
    let type_ = text(field(row, "type"));
    let at = iso_or_null(field(row, "scheduled_at"))
        .or_else(|| iso_or_null(field(row, "published_at")))
        .or_else(|| iso_or_null(field(row, "created_at")))
        .unwrap_or_else(|| madops_base::json::iso_ms(0));
    let words = if type_ == "social" || type_ == "profile-post" { text(&content_of(row)["text"]) } else { text(field(row, "content").get("subject").unwrap_or(&Value::Null)) };
    let name = text(field(row, "name"));
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    json!({
        "id": id_of(row),
        "type": type_,
        "name": name,
        "status": field(row, "status").clone(),
        "at": at,
        "scheduledAt": iso_or_null(field(row, "scheduled_at")),
        "endsAt": iso_or_null(field(row, "ends_at")),
        "accountIds": or_empty(field(row, "account_ids")),
        "tags": or_empty(field(row, "tags")),
        "approval": field(row, "approval").clone(),
        "outside": field(row, "outside").as_bool() == Some(true),
        "summary": js_slice(if name.is_empty() { &words } else { &name }, 0, Some(140)),
        "seriesId": if field(row, "series_id").is_string() { field(row, "series_id").clone() } else { Value::Null },
        "sentTo": sent_to(row),
    })
}

async fn campaigns_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (from, to) = (text(&input["from"]), text(&input["to"]));
    if madops_base::js::date_parse(&to) <= madops_base::js::date_parse(&from) {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let wanted: Option<Vec<String>> = input.get("statuses").map(|s| str_list(s).into_iter().flat_map(|s| if s == "sent" { SENT.iter().map(|x| (*x).to_owned()).collect() } else { vec![s] }).collect());
    let approver = match approver_of(&ctx, input.get("approver").unwrap_or(&Value::Null)) {
        Approver::Nobody => return Ok(json!({ "timeZone": zone_here(&ctx).await?, "campaigns": [] })),
        Approver::Anyone => Param::Null,
        Approver::User(id) => Param::from(id),
    };
    let opt = |key: &str| input.get(key).and_then(Value::as_str).map_or(Param::Null, Param::from);
    let params = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        Param::from(from.as_str()),
        Param::from(to.as_str()),
        input.get("types").map_or(Param::Null, |t| Param::array(&str_list(t))),
        wanted.as_ref().map_or(Param::Null, |w| Param::array(w)),
        opt("accountId"),
        opt("tag"),
        Param::from(input.get("limit").and_then(Value::as_i64).unwrap_or(500)),
        opt("approval"),
        approver,
    ];
    let sql = format!(
        "SELECT * FROM campaigns c WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND coalesce(scheduled_at, published_at, created_at) < $4
           AND coalesce(ends_at, scheduled_at, published_at, created_at) >= $3
           AND ($5::text[] IS NULL OR type = ANY ($5))
           AND ($6::text[] IS NULL OR status = ANY ($6) OR (type = 'ad' AND status = 'published') OR (type = 'email' AND status IN ('scheduled', 'sending') AND cardinality(bulk_job_ids) > 0))
           AND ($7::uuid IS NULL OR $7 = ANY (account_ids))
           AND ($8::text IS NULL OR $8 = ANY (tags))
           AND ($10::text IS NULL OR approval = $10)
           AND {}
         ORDER BY coalesce(scheduled_at, published_at, created_at), id LIMIT $9",
        waits_for("$11")
    );
    let found = rows_of(&db.query(&sql, &params).await?);
    let mut live = live_email_statuses(&ctx, db, &place, &found).await?;
    live.extend(live_ad_statuses(db, &place, &found).await?);
    let campaigns: Vec<Value> = found
        .iter()
        .map(|row| {
            let mut item = item_out(row);
            if let Some(status) = live.get(&id_of(row)) {
                item["status"] = json!(status);
            }
            item
        })
        .filter(|c| wanted.as_ref().is_none_or(|w| w.iter().any(|s| c["status"].as_str() == Some(s.as_str()))))
        .collect();
    Ok(json!({ "timeZone": zone_here(&ctx).await?, "campaigns": campaigns }))
}

async fn campaigns_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_campaign(db, &place, &text(&input["id"]), false, None).await?;
    let mut out = item_out(&row);
    let mut live = live_email_statuses(&ctx, db, &place, std::slice::from_ref(&row)).await?;
    live.extend(live_ad_statuses(db, &place, std::slice::from_ref(&row)).await?);
    if let Some(status) = live.get(&id_of(&row)) {
        out["status"] = json!(status);
    }
    out["approvalRequest"] = approval_request_of(&ctx, db, &place, &id_of(&row)).await?;
    Ok(out)
}

async fn campaigns_reschedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = unsent_again(&ctx, db, &place, live_campaign(db, &place, &text(&input["id"]), true, None).await?).await?;
    let status = madops_base::z::value_string(field(&before, "status"));
    if field(&before, "outside").as_bool() == Some(true) || !matches!(status.as_str(), "draft" | "waiting-approval" | "scheduled" | "failed") {
        return Err(invalid("id", "A Campaign that went out cannot be moved.").into());
    }
    let scheduled_at = text(&input["scheduledAt"]);
    let at = madops_base::js::date_parse(&scheduled_at);
    if (status == "scheduled" || status == "waiting-approval") && at.is_some_and(|at| at < ctx.now() - 60_000) {
        return Err(invalid("scheduledAt", "That time has passed; choose a later one.").into());
    }
    if field(&before, "type").as_str() == Some("email") && !crate::marketing::email_campaigns::jobs_of(&before).is_empty() {
        let was = field(&before, "scheduled_at").as_str().and_then(madops_base::js::date_parse).map(|ms| ms.div_euclid(1000) * 1000);
        if was.is_some() && was == at {
            return Ok(kept(&ctx, item_out(&before)));
        }
        require_right(&ctx, &place, "marketing", RoleAction::Send, "moving a scheduled email Campaign").await?;
        if asks_client_again(&ctx, db, &place, &before, Some(&input["scheduledAt"]), false, false).await?.is_some() {
            return Ok(item_out(&live_campaign(db, &place, &id_of(&before), false, None).await?));
        }
        let batch = unschedule(&ctx, db, &place, &before).await?;
        let mut ask = obj(vec![("id", json!(id_of(&before))), ("at", json!(scheduled_at))]);
        if let Some(batch) = batch {
            ask.insert("batch".into(), batch);
        }
        if let CallResult::Err(error) = ctx.tools().call(SEND_TOOL, Value::Object(ask)).await? {
            return Err(error.into());
        }
        let row = live_campaign(db, &place, &id_of(&before), false, None).await?;
        ctx.activity.event(BusinessEventInput::new("marketing.campaign.rescheduled", obj(vec![("campaignId", json!(id_of(&row))), ("scheduledAt", json!(scheduled_at))])));
        return Ok(item_out(&row));
    }
    if field(&before, "type").as_str() == Some("ad") {
        let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id_of(&before))];
        let held = db.query("SELECT ad_set_id FROM ads WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
        let set_id = held.first().map(row_of).and_then(|r| field(&r, "ad_set_id").as_str().map(str::to_owned));
        let set = match set_id {
            None => None,
            Some(set_id) => load_row(db, &place, &AD_SET, &set_id, true).await?,
        };
        if let Some(set) = set {
            if at_network_row(&set) {
                return Err(invalid("scheduledAt", "Its Ad set is at its network, where its start is fixed: duplicate it with ad-sets.duplicate to run it at another time.").into());
            }
            if let Some(ends) = iso_or_null(field(&set, "ends_at"))
                && madops_base::js::date_parse(&ends) <= at
            {
                return Err(invalid("scheduledAt", "That is after its Ad set ends; move the end first with ad-sets.update.").into());
            }
            settled(db, &place, &set, &obj(vec![("starts_at", json!(scheduled_at))]), ctx.now()).await?;
            let asks = [Ask::new(&id_of(&set), "ad-sets.update", &id_of(&set), Map::new())];
            let Some(seen_before) = ask_clients(&ctx, db, &place, &asks).await? else { return Ok(kept(&ctx, item_out(&before))) };
            let (moved, changed) = change_row(&ctx, db, &place, &AD_SET, &set, &obj(vec![("starts_at", json!(scheduled_at))]), false).await?;
            if !changed {
                return Ok(kept(&ctx, item_out(&before)));
            }
            schedule_onto_ads(&ctx, db, &place, &moved, false).await?;
            changed_clients(&ctx, db, &place, seen_before).await?;
            let row = live_campaign(db, &place, &id_of(&before), false, None).await?;
            ctx.activity.event(BusinessEventInput::new(
                "marketing.campaign.rescheduled",
                obj(vec![("campaignId", json!(id_of(&row))), ("scheduledAt", json!(scheduled_at)), ("adSetId", json!(id_of(&set)))]),
            ));
            return Ok(item_out(&row));
        }
    }
    let (row, changed) = change_post(&ctx, db, &place, &before, &obj(vec![("scheduled_at", json!(scheduled_at))])).await?;
    if !changed {
        return Ok(kept(&ctx, item_out(&row)));
    }
    tell_moved(&ctx, &row);
    Ok(item_out(&row))
}

pub fn tell_moved(ctx: &Ctx, row: &Row) {
    let mut data = obj(vec![("campaignId", json!(id_of(row))), ("scheduledAt", json!(iso_or_null(field(row, "scheduled_at"))))]);
    if field(row, "status").as_str() == Some("waiting-approval") {
        data.insert("attentionResolved".into(), json!(overdue_attention(&id_of(row))));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.campaign.rescheduled", data));
}

pub fn calendar_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "campaigns.list",
            title: "See Campaigns on the calendar",
            description: "Every Campaign of the Sub-account between two times (social posts, email campaigns, ads and business profile posts, including posts made directly on the networks), for the calendar by day, week or month or the list: by type, status (draft, waiting-approval, scheduled, sent, failed), social account, tag and approval (approval requested, or approver me: those whose open request waits for the calling User). Times are instants; timeZone is the Sub-account's, which the calendar shows them in. Ads span their days.",
            input: z::object([("from", instant()), ("to", instant()), ("types", list_param(z::enumeration(&["social", "email", "ad", "profile-post"])).optional()), ("statuses", list_param(z::enumeration(&["draft", "waiting-approval", "scheduled", "sent", "failed", "cancelled", "removed"])).optional()), ("accountId", ID.clone().optional()), ("tag", z::string().optional()), ("approval", approval_state().optional().describe("Only Campaigns whose approval is in this state; requested lists those waiting for a decision.")), ("approver", approver_me().optional()), ("limit", z::coerce_number().int().gte(1).lte(1000).optional())]),
            output: z::object([("timeZone", z::string()), ("campaigns", z::array(z::object([("id", ID.clone()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("name", z::string()), ("status", campaign_status()), ("at", instant()), ("scheduledAt", instant().nullable()), ("endsAt", instant().nullable()), ("accountIds", z::array(ID.clone())), ("tags", z::array(z::string())), ("approval", approval_state()), ("outside", z::boolean()), ("summary", z::string()), ("seriesId", ID.clone().nullable().describe("The repeating series a social post belongs to, null when it does not repeat.")), ("sentTo", sent_to_schema())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "from": "2027-01-18T00:00:00.000Z", "to": "2027-01-25T00:00:00.000Z" }), json!({ "from": "2027-01-01T00:00:00.000Z", "to": "2027-02-01T00:00:00.000Z", "types": ["social"] })],
            includes: vec!["settings.get", "records.bulk.status"],
            handler: handler(campaigns_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.get",
            title: "Read a Campaign",
            description: "One Campaign of any type as the calendar shows it: its type, status, time, accounts, tags and approval, with its open approval request (who may approve it, and the review links) or else the last one decided.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("name", z::string()), ("status", campaign_status()), ("at", instant()), ("scheduledAt", instant().nullable()), ("endsAt", instant().nullable()), ("accountIds", z::array(ID.clone())), ("tags", z::array(z::string())), ("approval", approval_state()), ("outside", z::boolean()), ("summary", z::string()), ("seriesId", ID.clone().nullable().describe("The repeating series a social post belongs to, null when it does not repeat.")), ("sentTo", sent_to_schema()), ("approvalRequest", approval_request())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.status"],
            handler: handler(campaigns_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "campaigns.reschedule",
            title: "Move a Campaign on the calendar",
            description: "Moves a Campaign that has not gone yet to another time, by dragging or by editing its time: it keeps its approval (an ad's client, who approved its dates, is asked again), and the move is logged and can be undone. A Campaign that went cannot be moved; a scheduled email Campaign's send is taken back before it starts and sent again at the new time, its recipients fixed again, in the same batches, inside its send window and, with recipientTimeZone, at that time in each recipient's zone. A draft ad's start is its Ad set's, so moving it moves the Ad set and every ad in it; one whose Ad set is at its network is refused. An internal agent's move of a scheduled Campaign waits for a person, as scheduling it does.",
            input: z::object([("id", ID.clone()), ("scheduledAt", instant())]),
            output: z::object([("id", ID.clone()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("name", z::string()), ("status", campaign_status()), ("at", instant()), ("scheduledAt", instant().nullable()), ("endsAt", instant().nullable()), ("accountIds", z::array(ID.clone())), ("tags", z::array(z::string())), ("approval", approval_state()), ("outside", z::boolean()), ("summary", z::string()), ("seriesId", ID.clone().nullable().describe("The repeating series a social post belongs to, null when it does not repeat."))]),
            tables: vec!["campaigns", "campaign_targets", "ad_sets", "campaign_approvals"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "id": EXAMPLE_ID, "scheduledAt": "2027-01-19T09:00:00.000Z" })],
            includes: vec!["records.bulk.get", "records.bulk.status", "records.bulk.cancel", "email-campaigns.schedule", "email-templates.render"],
            handler: handler(campaigns_reschedule),
            ..Tool::default()
        }),
    ]
}
