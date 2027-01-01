// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Param, database_now};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::record::{
    EXAMPLE_ID, FilterEnvOptions, ID, Reader, SaveOptions, SharedState, StateChange, apply_values, check_required, configuration, db_of, derived_id, ensure_tags, filter_env,
    find_records, invalid, json_object, lock_owner_change, not_found, one, place_of, place_today, record_lines, record_tool, require_right, require_staff, rows, save_states, state_of, tag_names, text,
};
use madops_base::shared::js;
use madops_base::event_jobs::event_job_input;
use madops_base::tenant::{INTERNAL_AGENTS, PrincipalKind, acting_user_of};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, Surface, Tool, WhenPaused, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::nested::call_tool;
use crate::opportunity::{
    Extras, MetricSide, add_opportunity, check_linked, check_stage, checked_followers, checked_lost_reason, checked_value, event, fields_for, followers_added, hold_linked,
    log_new_tag, moved, needs_for, refuse_second_open, save_opportunity, stage_event, status_event, won_revenue_event,
};
use crate::schemas::{at_risk_input, local_date, new_contact, new_contact_input, new_values, opportunity, owner_setting, probability, settings_out, source, status, value_input};
use crate::smart_tags::smart_tags_of;
use crate::store::{
    KIND, MODULE, OpportunityRow, PipelineRow, RiskThresholds, SETTINGS_KIND, SettingsNow, Source, Typed, describe_typed, fixed_defs, hold_pipelines, load_pipeline, load_rows,
    load_settings, lock_contacts_open, open_for, open_in_all, open_in_turn, read_opportunity, settings_of, visible_opportunity, visible_pipeline,
};
use madops_base::json::str_of;

const AGENT_DELETE_LIMIT: i64 = 100;

fn strings_of(input: &Value, key: &str) -> Option<Vec<String>> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn object_of(input: &Value, key: &str) -> Option<JsonObject> {
    input.get(key).and_then(Value::as_object).cloned()
}

fn stage_name(p: &PipelineRow, id: &str) -> String {
    p.state.stages.iter().find(|s| s.id == id).map_or_else(|| "a stage that was removed".to_owned(), |s| s.name.clone())
}

fn settings_json(s: &SettingsNow) -> Value {
    json!({
        "severalOpen": s.several_open,
        "lostReasons": s.lost_reasons,
        "currency": s.currency,
        "atRisk": s.at_risk.to_json(),
        "allowDifferentOwners": s.owners.allow_different_owners,
        "ownerFollowsContact": s.owners.owner_follows_contact,
        "contactOwnerFollows": s.owners.contact_owner_follows,
    })
}

async fn write_settings(ctx: &Ctx, next: &SettingsNow) -> Result<SettingsNow, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = load_settings(db, &place, true).await?;
    let id = current.as_ref().map_or_else(|| derived_id(&["opportunity-settings", &place.sub_account_id]), |c| c.id.clone());
    let before = current.as_ref().map(|c| {
        settings_json(&SettingsNow { several_open: c.several_open, lost_reasons: c.lost_reasons.clone(), currency: c.currency.clone(), at_risk: c.at_risk.clone(), owners: c.owners })
    });
    let after = settings_json(next);
    let row = one(
        db,
        "INSERT INTO opportunity_settings (sub_account_id, account_id, id, several_open, lost_reasons, currency, at_risk, allow_different_owners, owner_follows_contact, contact_owner_follows)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
     ON CONFLICT (sub_account_id, account_id) DO UPDATE SET several_open = $4, lost_reasons = $5, currency = $6, at_risk = $7,
       allow_different_owners = $8, owner_follows_contact = $9, contact_owner_follows = $10, version = opportunity_settings.version + 1
     RETURNING version",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            Param::from(next.several_open),
            Param::array(&next.lost_reasons),
            text(&next.currency),
            Param::json(&next.at_risk.to_json()),
            Param::from(next.owners.allow_different_owners),
            Param::from(next.owners.owner_follows_contact),
            Param::from(next.owners.contact_owner_follows),
        ],
    )
    .await?;
    let version = row.and_then(|r| r.i64("version")).unwrap_or(1);
    ctx.activity.change(ChangeLine::new(SETTINGS_KIND, &id, before.as_ref().map(json_object), Some(json_object(&after)), current.as_ref().map(|c| c.version), version));
    Ok(next.clone())
}

fn settings_answer(s: &SettingsNow) -> Value {
    json!({
        "severalOpen": s.several_open,
        "atRisk": s.at_risk.to_json(),
        "allowDifferentOwners": s.owners.allow_different_owners,
        "ownerFollowsContact": s.owners.owner_follows_contact,
        "contactOwnerFollows": s.owners.contact_owner_follows,
    })
}

async fn agent_delete_limit(ctx: &Ctx, action: &str, account_id: &str) -> Result<(), Error> {
    let Some(sponsor) = acting_user_of(&ctx.tenant.principal) else { return Ok(()) };
    if !ctx.not_by_a_person() || ctx.approved {
        return Ok(());
    }
    let kinds: Vec<&str> = INTERNAL_AGENTS.iter().map(|k| k.as_str()).collect();
    let counted = one(
        db_of(ctx)?,
        "SELECT count(*) AS n FROM activity_log
     WHERE account_id = $1 AND action = $2 AND on_behalf_of = $3 AND principal_kind = ANY ($4::text[]) AND at > now() - interval '30 days' AND undo_of IS NULL",
        &[text(account_id), text(action), text(sponsor), Param::array(&kinds)],
    )
    .await?;
    let done = counted.and_then(|r| r.i64("n")).unwrap_or(0);
    if done >= AGENT_DELETE_LIMIT {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("Agents acting for this User deleted {done} Opportunities in the last 30 days, more than {AGENT_DELETE_LIMIT}, so a person must approve each further delete."),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    Ok(())
}

fn ids_one(id: &str) -> [String; 1] {
    [id.to_owned()]
}

async fn read_one(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    read_opportunity(db, &place, Source::Ids(&ids_one(id)), &ctx.visibility).await
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pipeline_id = str_of(&input, "pipelineId").unwrap_or("").to_owned();
    let stage_id = str_of(&input, "stageId").unwrap_or("").to_owned();
    hold_pipelines(db, &place, std::slice::from_ref(&pipeline_id)).await?;
    let p = visible_pipeline(&ctx, &place, &pipeline_id, false, false).await?;
    let stage = check_stage(db, &place, &p, &stage_id, "stageId").await?;
    let new_contact = input.get("newContact").filter(|v| v.is_object());
    let given_contact = str_of(&input, "contactId").filter(|c| !c.is_empty());
    if new_contact.is_some() && given_contact.is_some() {
        return Err(invalid("newContact", "Give contactId or newContact, not both.").into());
    }
    let contact_id: Option<String> = match new_contact {
        Some(c) => {
            let made = call_tool(&ctx, "contacts.create", Value::Object(new_contact_input(c)), None).await?;
            made.get("id").and_then(Value::as_str).map(str::to_owned)
        }
        None => str_of(&input, "contactId").map(str::to_owned),
    };
    let company_id = str_of(&input, "companyId").map(str::to_owned);
    needs_for(contact_id.as_deref(), company_id.as_deref())?;
    hold_linked(db, &place, &[if new_contact.is_some() { None } else { contact_id.clone() }, company_id.clone()]).await?;
    if let (Some(contact), None) = (contact_id.as_deref().filter(|c| !c.is_empty()), new_contact) {
        check_linked(&ctx, &place, contact, "contact").await?;
    }
    if let Some(company) = company_id.as_deref().filter(|c| !c.is_empty()) {
        check_linked(&ctx, &place, company, "company").await?;
    }
    let status = str_of(&input, "status").unwrap_or(stage.status()).to_owned();
    let given = str_of(&input, "lostReason").map(js::trim).filter(|g| !g.is_empty());
    let lost_reason = match (status.as_str(), given) {
        ("lost", Some(given)) => Some(checked_lost_reason(db, &place, given, "lostReason").await?),
        _ => None,
    };
    let several = input.get("severalOpen") == Some(&Value::Bool(true)) && ctx.surface == Surface::Workflow;
    if status == "open" && !several {
        refuse_second_open(&ctx, &place, contact_id.as_deref(), &p.id, None, "contactId").await?;
    }
    let (amount_micros, currency) = match input.get("value") {
        None => (0, settings_of(db, &place).await?.currency),
        Some(value) => checked_value(db, &place, value, "value").await?,
    };
    let at = iso_ms(ctx.now());
    let closes = status == "won" || status == "lost";
    let typed = Typed {
        name: str_of(&input, "name").unwrap_or("").to_owned(),
        pipeline_id: p.id.clone(),
        stage_id: stage_id.clone(),
        stage_entered_at: at.clone(),
        stage_history: vec![json!({ "stageId": stage_id, "enteredAt": at })],
        status,
        lost_reason,
        amount_micros,
        currency,
        contact_id,
        company_id,
        expected_close_date: str_of(&input, "expectedCloseDate").map(str::to_owned),
        closed_on: match str_of(&input, "closedOn").filter(|_| ctx.tenant.principal.kind == PrincipalKind::Import) {
            _ if !closes => None,
            Some(day) => Some(day.to_owned()),
            None => Some(place_today(db, &place, ctx.now()).await?),
        },
        source: str_of(&input, "source").map(str::to_owned),
        probability: input.get("probability").and_then(Value::as_i64),
        close_date_slips: 0,
        close_date_slip_days: 0,
        close_date_last: None,
    };
    let extras = Extras {
        owner_id: str_of(&input, "ownerId").map(str::to_owned),
        follower_ids: strings_of(&input, "followerIds"),
        tags: strings_of(&input, "tags"),
        fields: object_of(&input, "fields"),
        ..Extras::default()
    };
    let id = add_opportunity(&ctx, db, &place, typed, extras, "").await?;
    read_one(&ctx, &id).await
}

async fn upsert(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pipeline_id = str_of(&input, "pipelineId").unwrap_or("").to_owned();
    let contact_id = str_of(&input, "contactId").unwrap_or("").to_owned();
    let company_id = str_of(&input, "companyId").map(str::to_owned);
    hold_pipelines(db, &place, std::slice::from_ref(&pipeline_id)).await?;
    let p = visible_pipeline(&ctx, &place, &pipeline_id, false, false).await?;
    if let Some(stage_id) = str_of(&input, "stageId") {
        check_stage(db, &place, &p, stage_id, "stageId").await?;
    }
    hold_linked(db, &place, &[Some(contact_id.clone()), company_id.clone()]).await?;
    check_linked(&ctx, &place, &contact_id, "contact").await?;
    if let Some(company) = company_id.as_deref().filter(|c| !c.is_empty()) {
        check_linked(&ctx, &place, company, "company").await?;
    }
    let value = match input.get("value") {
        None => None,
        Some(v) => Some(checked_value(db, &place, v, "value").await?),
    };
    let open = open_in_turn(db, &place, &contact_id, &p.id).await?.into_iter().next();
    let Some(open) = open else {
        let Some(name) = str_of(&input, "name").or_else(|| str_of(&input, "nameIfNew")).map(str::to_owned) else {
            return Err(invalid("name", "A new Opportunity needs a name.").into());
        };
        let length = js::len16(&name);
        if length > 300 {
            return Err(invalid("nameIfNew", format!("A new Opportunity's name is at most 300 characters; this has {length}.")).into());
        }
        let stage = p.state.stages.iter().find(|s| Some(s.id.as_str()) == str_of(&input, "stageId")).or_else(|| p.state.stages.first());
        let stage_id = stage.map(|s| s.id.clone()).unwrap_or_default();
        let won = stage.is_some_and(|s| s.won);
        let at = iso_ms(ctx.now());
        let (amount_micros, currency) = match &value {
            Some((micros, currency)) => (*micros, currency.clone()),
            None => (0, settings_of(db, &place).await?.currency),
        };
        let typed = Typed {
            name,
            pipeline_id: p.id.clone(),
            stage_id: stage_id.clone(),
            stage_entered_at: at.clone(),
            stage_history: vec![json!({ "stageId": stage_id, "enteredAt": at })],
            status: if won { "won" } else { "open" }.to_owned(),
            lost_reason: None,
            amount_micros,
            currency,
            contact_id: Some(contact_id.clone()),
            company_id,
            expected_close_date: str_of(&input, "expectedCloseDate").map(str::to_owned),
            closed_on: if won { Some(place_today(db, &place, ctx.now()).await?) } else { None },
            source: str_of(&input, "source").map(str::to_owned),
            probability: input.get("probability").and_then(Value::as_i64),
            close_date_slips: 0,
            close_date_slip_days: 0,
            close_date_last: None,
        };
        let extras = Extras {
            owner_id: str_of(&input, "ownerId").map(str::to_owned),
            follower_ids: strings_of(&input, "followerIds"),
            tags: strings_of(&input, "tags"),
            fields: object_of(&input, "fields"),
            ..Extras::default()
        };
        let id = add_opportunity(&ctx, db, &place, typed, extras, "").await?;
        return Ok(json!({ "result": "created", "opportunity": read_one(&ctx, &id).await? }));
    };
    require_right(&ctx, &place, MODULE, RoleAction::Edit, "updating the matching Opportunity").await?;
    if input.get("ownerId").is_some() {
        lock_owner_change(db, &place, std::slice::from_ref(&open.id)).await?;
    }
    let (record, row) = visible_opportunity(&ctx, &place, &open.id, true, false).await?;
    let mut next = row.typed.clone();
    if let Some(name) = str_of(&input, "name") {
        next.name = name.to_owned();
    }
    if let Some((micros, currency)) = &value {
        next.amount_micros = *micros;
        next.currency = currency.clone();
    }
    if let Some(company) = str_of(&input, "companyId") {
        next.company_id = Some(company.to_owned());
    }
    if let Some(date) = str_of(&input, "expectedCloseDate") {
        next.expected_close_date = Some(date.to_owned());
    }
    if let Some(source) = str_of(&input, "source") {
        next.source = Some(source.to_owned());
    }
    if let Some(probability) = input.get("probability").and_then(Value::as_i64) {
        next.probability = Some(probability);
    }
    if let Some(stage) = p.state.stages.iter().find(|s| Some(s.id.as_str()) == str_of(&input, "stageId") && s.id != next.stage_id) {
        next = moved(&next, &p.id, stage, &iso_ms(ctx.now()), &place_today(db, &place, ctx.now()).await?);
    }
    let status_change = (row.typed.status != next.status).then(|| status_event(&open.id, &row.typed, &next));
    let (defs, hidden) = fields_for(&ctx, db, &place).await?;
    let mut shared = state_of(&record.shared());
    if let Some(owner) = str_of(&input, "ownerId") {
        require_staff(db, &place, owner, "ownerId").await?;
        shared.owner_id = Some(owner.to_owned());
    }
    if let Some(followers) = strings_of(&input, "followerIds") {
        shared.follower_ids = checked_followers(db, &place, &followers, "followerIds").await?;
    }
    if let Some(fields) = object_of(&input, "fields") {
        shared.fields = apply_values(&defs, &record.fields, &fields, &hidden, "fields")?;
        check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    }
    let names = tag_names(&strings_of(&input, "tags").unwrap_or_default(), "tags")?;
    if !names.is_empty() {
        let tags = ensure_tags(db, &place, &names, &mut |tag| log_new_tag(&ctx, tag)).await?;
        let mut ids = shared.tag_ids.clone();
        for t in tags {
            if !ids.contains(&t.id) {
                ids.push(t.id);
            }
        }
        ids.sort();
        shared.tag_ids = ids;
    }
    let version = save_opportunity(&ctx, db, &place, (&record, &row), next, shared.clone(), &defs, None).await?;
    if version.is_none() {
        let out = json!({ "result": "updated", "opportunity": read_one(&ctx, &open.id).await? });
        return Ok(kept(&ctx, out));
    }
    followers_added(&ctx, &open.id, &record.follower_ids, &shared.follower_ids, None);
    ctx.activity.event(event("opportunities.updated", &open.id, json!({ "opportunityId": open.id })));
    if let Some(e) = status_change {
        ctx.activity.event(e);
    }
    Ok(json!({ "result": "updated", "opportunity": read_one(&ctx, &open.id).await? }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let (record, row) = visible_opportunity(&ctx, &place, str_of(&input, "id").unwrap_or(""), false, false).await?;
    let deleted = record.deleted_at.is_some();
    let mut out = read_opportunity(db, &place, Source::Loaded(record, row), &ctx.visibility).await?;
    if input.get("smartTags") != Some(&Value::Bool(true)) {
        return Ok(out);
    }
    let env = filter_env(db, &place, KIND, Reader::Context(&ctx), FilterEnvOptions::default()).await?;
    let id = out.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut carried = smart_tags_of(db, &place, &env, &ctx.visibility, std::slice::from_ref(&id), deleted).await?;
    if let Value::Object(map) = &mut out {
        map.insert("smartTags".into(), Value::Array(carried.remove(&id).unwrap_or_default()));
    }
    Ok(out)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    if input.get("ownerId").is_some() {
        lock_owner_change(db, &place, std::slice::from_ref(&id)).await?;
    }
    hold_linked(db, &place, &[str_of(&input, "contactId").map(str::to_owned), str_of(&input, "companyId").map(str::to_owned)]).await?;
    let (record, row) = visible_opportunity(&ctx, &place, &id, true, false).await?;
    if let Some(version) = input.get("version").and_then(Value::as_i64) {
        if version != record.version {
            return Err(invalid(
                "version",
                format!(
                    "\"{}\" was changed since version {version}: it is now version {}, {}. Read it again and save your change on top.",
                    row.typed.name,
                    record.version,
                    describe_typed(&row.typed)
                ),
            )
            .into());
        }
    }
    let mut next = row.typed.clone();
    if let Some(name) = str_of(&input, "name") {
        next.name = name.to_owned();
    }
    if let Some(value) = input.get("value") {
        let (micros, currency) = checked_value(db, &place, value, "value").await?;
        next.amount_micros = micros;
        next.currency = currency;
    }
    if let Some(contact) = input.get("contactId") {
        let contact = contact.as_str().map(str::to_owned);
        if let Some(c) = &contact {
            if Some(c) != row.typed.contact_id.as_ref() {
                check_linked(&ctx, &place, c, "contact").await?;
            }
        }
        next.contact_id = contact;
    }
    if let Some(company) = input.get("companyId") {
        let company = company.as_str().map(str::to_owned);
        if let Some(c) = &company {
            if Some(c) != row.typed.company_id.as_ref() {
                check_linked(&ctx, &place, c, "company").await?;
            }
        }
        next.company_id = company;
    }
    needs_for(next.contact_id.as_deref(), next.company_id.as_deref())?;
    if next.contact_id != row.typed.contact_id && next.status == "open" {
        refuse_second_open(&ctx, &place, next.contact_id.as_deref(), &next.pipeline_id, Some(&row.id), "contactId").await?;
    }
    if let Some(date) = input.get("expectedCloseDate") {
        next.expected_close_date = date.as_str().map(str::to_owned);
    }
    if let Some(source) = input.get("source") {
        next.source = source.as_str().map(str::to_owned);
    }
    if let Some(probability) = input.get("probability") {
        next.probability = probability.as_i64();
    }
    let (defs, hidden) = fields_for(&ctx, db, &place).await?;
    let mut shared = state_of(&record.shared());
    if let Some(owner) = input.get("ownerId") {
        if let Some(owner) = owner.as_str() {
            require_staff(db, &place, owner, "ownerId").await?;
        }
        shared.owner_id = owner.as_str().map(str::to_owned);
    }
    if let Some(followers) = strings_of(&input, "followerIds") {
        shared.follower_ids = checked_followers(db, &place, &followers, "followerIds").await?;
    }
    if let Some(fields) = object_of(&input, "fields") {
        shared.fields = apply_values(&defs, &record.fields, &fields, &hidden, "fields")?;
        check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    }
    let version = save_opportunity(&ctx, db, &place, (&record, &row), next, shared.clone(), &defs, None).await?;
    if version.is_none() {
        let out = read_one(&ctx, &record.id).await?;
        return Ok(kept(&ctx, out));
    }
    followers_added(&ctx, &record.id, &record.follower_ids, &shared.follower_ids, None);
    ctx.activity.event(event("opportunities.updated", &record.id, json!({ "opportunityId": record.id })));
    read_one(&ctx, &record.id).await
}

async fn customer_update(mut input: Value, mut ctx: Ctx) -> Result<Value, Error> {
    let Some(contact_id) = ctx.tenant.talking_to.clone().filter(|id| !id.is_empty()) else { return Err(not_found().into()) };
    let open = open_in_all(db_of(&ctx)?, &place_of(&ctx.tenant)?, &contact_id).await?;
    let [id] = open.as_slice() else {
        let why = if open.is_empty() { "They have no open Opportunity" } else { "They have several open Opportunities, and which one this is about isn't clear" };
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("{why}, so nothing was saved.")).into());
    };
    ctx.visibility.record_ids = Some(vec![id.clone()]);
    input["id"] = json!(id);
    update(input, ctx).await?;
    Ok(json!({ "done": true }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (record, row) = visible_opportunity(&ctx, &place, str_of(&input, "id").unwrap_or(""), true, true).await?;
    if record.deleted_at.is_some() {
        let out = read_one(&ctx, &record.id).await?;
        return Ok(kept(&ctx, out));
    }
    agent_delete_limit(&ctx, "opportunities.delete", &place.account_id).await?;
    let at = iso_ms(database_now(db).await?);
    let none = fixed_defs(Vec::new());
    let next = SharedState { deleted_at: Some(at), ..state_of(&record.shared()) };
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    ctx.activity.event(event("opportunities.deleted", &record.id, json!({ "opportunityId": record.id })));
    won_revenue_event(&ctx, &record.id, &MetricSide::new(Some(row.typed.clone()), false), &MetricSide::new(Some(row.typed.clone()), true), record.owner_id.as_deref());
    read_one(&ctx, &record.id).await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let likely = load_rows(db, &place, std::slice::from_ref(&id), false).await?.get(&id).map(|r| r.typed.pipeline_id.clone());
    hold_pipelines(db, &place, &likely.iter().cloned().collect::<Vec<_>>()).await?;
    let (record, row) = visible_opportunity(&ctx, &place, &id, true, true).await?;
    if record.deleted_at.is_none() {
        return Err(not_found().into());
    }
    if Some(&row.typed.pipeline_id) != likely.as_ref() {
        hold_pipelines(db, &place, std::slice::from_ref(&row.typed.pipeline_id)).await?;
    }
    let p = load_pipeline(db, &place, &row.typed.pipeline_id, false).await?;
    if p.as_ref().is_none_or(|p| p.state.deleted_at.is_some()) {
        let name = p.as_ref().map_or_else(|| row.typed.pipeline_id.clone(), |p| p.state.name.clone());
        return Err(invalid("id", format!("\"{}\" is in the pipeline \"{name}\", which is in the trash; restore the pipeline first.", row.typed.name)).into());
    }
    if row.typed.status == "open" {
        refuse_second_open(&ctx, &place, row.typed.contact_id.as_deref(), &row.typed.pipeline_id, Some(&row.id), "id").await?;
    }
    let none = fixed_defs(Vec::new());
    let next = SharedState { deleted_at: None, ..state_of(&record.shared()) };
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &none, SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    rows(db, "UPDATE opportunities SET trashed_with = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)]).await?;
    ctx.activity.event(event("opportunities.restored", &record.id, json!({ "opportunityId": record.id })));
    won_revenue_event(&ctx, &record.id, &MetricSide::new(Some(row.typed.clone()), true), &MetricSide::new(Some(row.typed.clone()), false), record.owner_id.as_deref());
    read_one(&ctx, &record.id).await
}

async fn move_one(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let likely = match str_of(&input, "pipelineId") {
        Some(p) => Some(p.to_owned()),
        None => load_rows(db, &place, std::slice::from_ref(&id), false).await?.get(&id).map(|r| r.typed.pipeline_id.clone()),
    };
    hold_pipelines(db, &place, &likely.iter().cloned().collect::<Vec<_>>()).await?;
    let (record, row): (_, OpportunityRow) = visible_opportunity(&ctx, &place, &id, true, false).await?;
    let from = load_pipeline(db, &place, &row.typed.pipeline_id, false).await?;
    if let Some(version) = input.get("version").and_then(Value::as_i64) {
        if version != record.version {
            let stage = from.as_ref().map_or_else(|| row.typed.stage_id.clone(), |f| stage_name(f, &row.typed.stage_id));
            return Err(invalid("version", format!("\"{}\" was changed since version {version}: it is really in the stage \"{stage}\" now (version {}).", row.typed.name, record.version)).into());
        }
    }
    let pipeline_id = str_of(&input, "pipelineId").map_or_else(|| row.typed.pipeline_id.clone(), str::to_owned);
    if Some(&pipeline_id) != likely.as_ref() {
        hold_pipelines(db, &place, std::slice::from_ref(&pipeline_id)).await?;
    }
    let p = visible_pipeline(&ctx, &place, &pipeline_id, false, false).await?;
    let stage_id = match str_of(&input, "stageId") {
        Some(s) => s.to_owned(),
        None if pipeline_id == row.typed.pipeline_id => row.typed.stage_id.clone(),
        None => p.state.stages.first().map_or_else(|| row.typed.stage_id.clone(), |s| s.id.clone()),
    };
    let stage = check_stage(db, &place, &p, &stage_id, "stageId").await?;
    if pipeline_id == row.typed.pipeline_id && stage_id == row.typed.stage_id {
        let out = read_one(&ctx, &record.id).await?;
        return Ok(kept(&ctx, out));
    }
    if pipeline_id != row.typed.pipeline_id && row.typed.status == "open" {
        refuse_second_open(&ctx, &place, row.typed.contact_id.as_deref(), &pipeline_id, Some(&row.id), "contactId").await?;
    }
    let next = moved(&row.typed, &pipeline_id, stage, &iso_ms(ctx.now()), &place_today(db, &place, ctx.now()).await?);
    let status_change = (row.typed.status != next.status).then(|| status_event(&record.id, &row.typed, &next));
    save_opportunity(&ctx, db, &place, (&record, &row), next.clone(), state_of(&record.shared()), &[], None).await?;
    ctx.activity.event(stage_event(&record.id, &row.typed, &next));
    if let Some(e) = status_change {
        ctx.activity.event(e);
    }
    read_one(&ctx, &record.id).await
}

async fn value_from_estimate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let unchanged = || Ok(kept(&ctx, json!({ "filled": false })));
    let Some(estimate_id) = str_of(&input, "recordId") else { return unchanged() };
    let estimate = call_tool(&ctx, "payments.estimates.get", json!({ "id": estimate_id }), None).await?;
    let (Some(id), Some(micros)) = (str_of(&estimate, "opportunityId"), estimate["total"]["amountMicros"].as_i64().filter(|m| *m > 0)) else { return unchanged() };
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let currency = settings_of(db, &place).await?.currency;
    let record = find_records(db, &place, &[id.to_owned()], true).await?.swap_remove(id).filter(|r| r.kind == KIND && r.deleted_at.is_none());
    let row = load_rows(db, &place, &[id.to_owned()], true).await?.remove(id);
    let (Some(record), Some(row)) = (record, row) else { return unchanged() };
    if row.typed.amount_micros != 0 || str_of(&estimate, "status") != Some("accepted") || str_of(&estimate["total"], "currency") != Some(currency.as_str()) {
        return unchanged();
    }
    let next = Typed { amount_micros: micros, currency, ..row.typed.clone() };
    save_opportunity(&ctx, db, &place, (&record, &row), next, state_of(&record.shared()), &[], None).await?;
    ctx.activity.event(event("opportunities.updated", id, json!({ "opportunityId": id })));
    Ok(json!({ "filled": true }))
}

async fn status_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (record, row) = visible_opportunity(&ctx, &place, str_of(&input, "id").unwrap_or(""), true, false).await?;
    let status = str_of(&input, "status").unwrap_or("open").to_owned();
    let mut next = row.typed.clone();
    next.status = status.clone();
    let closes = status == "won" || status == "lost";
    let given = str_of(&input, "lostReason").map(js::trim).filter(|g| !g.is_empty());
    if let (true, Some(given)) = (status == "lost", given) {
        next.lost_reason = Some(checked_lost_reason(db, &place, given, "lostReason").await?);
    } else if status != "lost" {
        next.lost_reason = None;
    } else {
        next.lost_reason = if row.typed.status == "lost" { row.typed.lost_reason.clone() } else { None };
    }
    next.closed_on = if closes {
        match str_of(&input, "closedOn") {
            Some(date) => Some(date.to_owned()),
            None => match &row.typed.closed_on {
                Some(on) if row.typed.status == "won" || row.typed.status == "lost" => Some(on.clone()),
                _ => Some(place_today(db, &place, ctx.now()).await?),
            },
        }
    } else {
        None
    };
    if row.typed.status != "open" && status == "open" && row.typed.contact_id.is_some() {
        refuse_second_open(&ctx, &place, row.typed.contact_id.as_deref(), &row.typed.pipeline_id, Some(&row.id), "contactId").await?;
    }
    let version = save_opportunity(&ctx, db, &place, (&record, &row), next.clone(), state_of(&record.shared()), &[], None).await?;
    if version.is_none() {
        let out = read_one(&ctx, &record.id).await?;
        return Ok(kept(&ctx, out));
    }
    ctx.activity.event(status_event(&record.id, &row.typed, &next));
    read_one(&ctx, &record.id).await
}

async fn lost_reasons_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut reasons: Vec<String> = Vec::new();
    for reason in strings_of(&input, "reasons").unwrap_or_default() {
        let lower = js::to_lower(&reason);
        if !reasons.iter().any(|r| js::to_lower(r) == lower) {
            reasons.push(reason);
        }
    }
    let current = settings_of(db, &place).await?;
    if same_value(&json!(current.lost_reasons), &json!(reasons)) {
        return Ok(kept(&ctx, json!({ "reasons": current.lost_reasons })));
    }
    let saved = write_settings(&ctx, &SettingsNow { lost_reasons: reasons, ..current }).await?;
    Ok(json!({ "reasons": saved.lost_reasons }))
}

async fn lost_reasons_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "reasons": settings_of(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?.lost_reasons }))
}

async fn settings_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let flag = |key: &str| input.get(key).and_then(Value::as_bool);
    let (allow, follows, contact_follows) = (flag("allowDifferentOwners"), flag("ownerFollowsContact"), flag("contactOwnerFollows"));
    if input.get("severalOpen").is_none() && input.get("atRisk").is_none() && allow.is_none() && follows.is_none() && contact_follows.is_none() {
        return Err(invalid("severalOpen", "Give at least one of severalOpen, atRisk, allowDifferentOwners, ownerFollowsContact and contactOwnerFollows.").into());
    }
    let current = settings_of(db, &place).await?;
    let given = input.get("atRisk").cloned().unwrap_or(Value::Null);
    let pick = |key: &str, now: i64| given.get(key).and_then(Value::as_i64).unwrap_or(now);
    let at_risk = RiskThresholds {
        slips_high: pick("slipsHigh", current.at_risk.slips_high),
        days_high: pick("daysHigh", current.at_risk.days_high),
        slips_medium: pick("slipsMedium", current.at_risk.slips_medium),
        days_medium: pick("daysMedium", current.at_risk.days_medium),
    };
    if at_risk.slips_medium > at_risk.slips_high {
        return Err(invalid("atRisk.slipsMedium", format!("Medium risk needs no more slips than high risk: {} is more than {}.", at_risk.slips_medium, at_risk.slips_high)).into());
    }
    if at_risk.days_medium > at_risk.days_high {
        return Err(invalid("atRisk.daysMedium", format!("Medium risk needs no more days in a stage than high risk: {} is more than {}.", at_risk.days_medium, at_risk.days_high)).into());
    }
    let mut owners = current.owners;
    if let Some(v) = allow {
        owners.allow_different_owners = v;
    }
    if let Some(v) = follows {
        owners.owner_follows_contact = v;
    }
    if let Some(v) = contact_follows {
        owners.contact_owner_follows = v;
    }
    let next = SettingsNow { several_open: flag("severalOpen").unwrap_or(current.several_open), at_risk, owners, ..current.clone() };
    if same_value(&settings_answer(&next), &settings_answer(&current)) {
        return Ok(kept(&ctx, settings_answer(&current)));
    }
    Ok(settings_answer(&write_settings(&ctx, &next).await?))
}

async fn settings_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(settings_answer(&settings_of(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?))
}

async fn upsert_holders(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pipeline_id = str_of(&input, "pipelineId").unwrap_or("").to_owned();
    let contact_ids = strings_of(&input, "contactIds").unwrap_or_default();
    hold_pipelines(db, &place, std::slice::from_ref(&pipeline_id)).await?;
    if input.get("hold") == Some(&Value::Bool(true)) {
        lock_contacts_open(db, &place, &contact_ids.iter().cloned().map(Some).collect::<Vec<_>>()).await?;
    }
    let open = open_for(db, &place, &contact_ids, &pipeline_id, None).await?;
    Ok(json!({ "ids": open.iter().map(|o| o.id.clone()).collect::<Vec<_>>() }))
}

async fn money_held(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let held = one(
        db_of(&ctx)?,
        "SELECT EXISTS (SELECT 1 FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND amount_micros > 0) AS held",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(json!({ "held": held.and_then(|r| r.bool("held")) == Some(true) }))
}

fn replaced(mut fields: Vec<(&'static str, Schema)>, changes: Vec<(&'static str, Schema)>) -> Vec<(&'static str, Schema)> {
    for (key, schema) in changes {
        match fields.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = schema,
            None => fields.push((key, schema)),
        }
    }
    fields
}

const WRITE_TABLES: [&str; 7] = ["records", "opportunities", "record_state", "record_followers", "record_tags", "tags", "custom_field_index"];

pub fn tools() -> Vec<Tool> {
    let create_input = replaced(
        new_values(),
        vec![
            ("newContact", new_contact().optional().describe("A person to add as a Contact and make the Opportunity for, instead of contactId; at least a name, email or phone.")),
            ("status", status().optional()),
            ("lostReason", z::string().max(200).optional().describe("One of the lost reasons, when status is lost; ignored otherwise.")),
            ("closedOn", local_date().optional().describe("The day it was won or lost. Taken only from an import: anyone else sets it with opportunities.status.set.")),
            (
                "severalOpen",
                z::boolean().optional().describe(
                    "For a workflow's Opportunity step that allows several: true adds it open even when the Contact has an open one in this pipeline and the Sub-account allows one per Contact. Taken only from a workflow.",
                ),
            ),
        ],
    );
    let upsert_input = replaced(
        new_values(),
        vec![
            ("name", z::string().trim().min(1).max(300).optional()),
            (
                "nameIfNew",
                z::string().trim().min(1).optional().describe("The name only a new Opportunity takes, when name is not given; one found keeps its own. At most 300 characters, checked when it names one."),
            ),
            ("stageId", ID.clone().optional()),
            ("contactId", ID.clone()),
        ],
    );
    let owner_fields = owner_setting();
    let owner = |key: &str| owner_fields.iter().find(|(k, _)| *k == key).map(|(_, s)| s.clone()).expect("an owner setting");
    vec![
        record_tool(Tool {
            name: "opportunities.create",
            title: "Add an Opportunity",
            asked_as: vec!["add a deal"],
            description: "Use this to add an Opportunity for a Contact or Company in a pipeline stage (ids from pipelines.list), with a value in the Sub-account's currency. For a person not yet in the CRM, give newContact instead of contactId: they are added as a Contact in the same step. It starts open unless status is won, lost (with a lost reason) or abandoned.",
            input: z::object(create_input),
            output: opportunity(),
            tables: WRITE_TABLES.to_vec(),
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            calls: Some(Calls::Only(vec!["contacts.create"])),
            examples: vec![json!({ "name": "Ada website", "pipelineId": EXAMPLE_ID, "stageId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "value": { "amountMicros": 5_000_000_000_i64 } })],
            mcp_core: true,
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.upsert",
            title: "Add or update a Contact's Opportunity",
            description: "Finds the Contact's open Opportunity in the pipeline and updates it with the values given, or adds one when there is none. A new one needs a name (name, or nameIfNew: the name only a new one takes, so one found keeps its own); its stage is the pipeline's first unless given.",
            input: z::object(upsert_input),
            output: z::object([("result", z::enumeration(&["created", "updated"])), ("opportunity", opportunity())]),
            tables: WRITE_TABLES.to_vec(),
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            examples: vec![json!({ "pipelineId": EXAMPLE_ID, "contactId": EXAMPLE_ID, "name": "Ada website", "value": { "amountMicros": 7_500_000_000_i64 } })],
            handler: handler(upsert),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.upsert.holders",
            title: "Hold the pipeline and find open Opportunities for a batch of upserts",
            description: "For adding prospects to the CRM. Holds the pipeline before any Record and finds the open Opportunities the batch may update. After the calling tool takes the Records, checks again under the Contacts' turns. Each upsert still checks its own rights.",
            input: z::object([("pipelineId", ID.clone()), ("contactIds", z::array(ID.clone())), ("hold", z::boolean())]),
            output: z::object([("ids", z::array(ID.clone()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            nested_in: Some(vec!["prospects.add-to-crm"]),
            examples: vec![json!({ "pipelineId": EXAMPLE_ID, "contactIds": [], "hold": false })],
            handler: handler(upsert_holders),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.get",
            title: "Read an Opportunity",
            description: "Use this to read one Opportunity by its id (from opportunities.list): its pipeline and stage, status, value, owner, Contact or Company, tags and custom fields; with smartTags: true, the smart tags it carries now.",
            input: z::object([("id", ID.clone()), ("smartTags", z::query_boolean().optional().describe("True adds the smart tags it carries now (those whose rule it matches)."))]),
            output: opportunity(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            mcp_core: true,
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.update",
            title: "Edit an Opportunity",
            description: "Use this to change an Opportunity's name, value, owner, expected close date, own win probability, Contact or Company, or custom fields. Its stage changes with opportunities.move and its status with opportunities.status.set.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional().describe("The version you saw; a newer stored version refuses the save.")),
                ("name", z::string().trim().min(1).max(300).optional()),
                ("value", value_input().optional()),
                ("ownerId", ID.clone().nullable().optional()),
                ("contactId", ID.clone().nullable().optional()),
                ("companyId", ID.clone().nullable().optional()),
                ("expectedCloseDate", local_date().nullable().optional()),
                ("source", source().nullable().optional()),
                ("probability", probability().nullable().optional()),
                ("followerIds", z::array(ID.clone()).max(100).optional().describe("The Users who follow it, replacing those who do; each one added gets a Notification.")),
                ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key; null clears one.")),
            ]),
            output: opportunity(),
            tables: vec!["records", "opportunities", "record_state", "record_followers", "custom_field_index"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "value": { "amountMicros": 7_500_000_000_i64 } }), json!({ "id": EXAMPLE_ID, "name": "Ada website redesign" })],
            mcp_core: true,
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.customer.update",
            title: "Fill in the customer's Opportunity",
            description: "Use this to save what the customer you are talking to says on the one open Opportunity they have, only in the fields the agent's author picked (settableFields, as opportunity.value). With none open, or several, it saves nothing and says so.",
            input: z::object([
                ("value", value_input().optional()),
                ("expectedCloseDate", local_date().nullable().optional().describe("The day they want it by, or mean to decide.")),
                ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key; null clears one.")),
            ]),
            output: z::object([("done", z::boolean())]),
            tables: vec!["records", "opportunities", "record_state", "custom_field_index"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            principals: vec![PrincipalKind::LiveAiAgent],
            examples: vec![json!({ "value": { "amountMicros": 7_500_000_000_i64 } }), json!({ "expectedCloseDate": "2027-03-01" })],
            handler: handler(customer_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.delete",
            title: "Delete an Opportunity",
            description: "Moves an Opportunity to the trash for 90 days, where it can be restored to its stage with its notes, Tasks and files. It leaves the board, lists and search at once.",
            input: z::object([("id", ID.clone())]),
            output: opportunity(),
            tables: vec!["records"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            sensitive: Some(Sensitivity { kind: SensitiveKind::BulkDelete, applies_to: Some(Arc::new(|_: &Value| false)), agents_only: false, agents_at_run_time: false }),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.restore",
            title: "Restore an Opportunity",
            description: "Brings an Opportunity back from the trash, in the stage it was in, with its notes, Tasks and files.",
            input: z::object([("id", ID.clone())]),
            output: opportunity(),
            tables: vec!["records"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.move",
            title: "Move an Opportunity",
            asked_as: vec!["move a deal"],
            description: "Use this to move an Opportunity to another stage of its pipeline, or to another pipeline (ids from pipelines.list). Without stageId it goes to that pipeline's first stage.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::number().int().optional().describe("The version you saw; a newer stored version refuses the move.")),
                ("pipelineId", ID.clone().optional()),
                ("stageId", ID.clone().optional()),
            ]),
            output: opportunity(),
            tables: vec!["records", "opportunities"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "stageId": EXAMPLE_ID })],
            mcp_core: true,
            handler: handler(move_one),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.status.set",
            title: "Set an Opportunity's status",
            description: "Use this to mark an Opportunity open, won, lost or abandoned; lost takes one of the Sub-account's lost reasons. Won or lost sets the close date to today unless closedOn gives another.",
            input: z::object([("id", ID.clone()), ("status", status()), ("lostReason", z::string().max(200).optional()), ("closedOn", local_date().optional())]),
            output: opportunity(),
            tables: vec!["records", "opportunities"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID, "status": "won" }), json!({ "id": EXAMPLE_ID, "status": "lost", "lostReason": "Price" })],
            mcp_core: true,
            handler: handler(status_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.lost-reasons.update",
            title: "Change the lost reasons",
            description: "Replaces the Sub-account's list of lost reasons with this one, in order. Opportunities already lost keep their reason.",
            input: z::object([("reasons", z::array(z::string().trim().min(1).max(200)).max(100))]),
            output: z::object([("reasons", z::array(z::string()))]),
            tables: vec!["opportunity_settings"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
            copy: configuration(),
            examples: vec![json!({ "reasons": ["Price", "Timing", "Chose a competitor"] })],
            handler: handler(lost_reasons_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.lost-reasons.list",
            title: "List the lost reasons",
            description: "The Sub-account's lost reasons, in order: the ones marking an Opportunity lost picks from.",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: z::object([("reasons", z::array(z::string()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(lost_reasons_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.settings.update",
            title: "Change the Opportunities settings",
            description: "Allows (severalOpen true) or refuses several open Opportunities for the same Contact in one pipeline (a new Sub-account allows one); sets when the forecast calls an open Opportunity at risk (atRisk): high once its close date moved later slipsHigh times (2 until changed) or it sat in its stage daysHigh days (14), medium at slipsMedium times (1) or daysMedium days (7), low when only its expected close date passed; and how an Opportunity's owner and its primary Contact's owner go together: allowDifferentOwners (true until changed; false keeps them in step, so setting either owner sets the other: the Contact's open Opportunities, or the Opportunity's primary Contact), ownerFollowsContact (an Opportunity's new owner starts following its primary Contact; false until changed) and contactOwnerFollows (a Contact's new owner starts following every Opportunity it is the primary Contact of; false until changed). Turning one off stops it from then on and takes no owner or follower off. Give any of them; the answer is every setting as it now holds.",
            input: z::object([
                ("severalOpen", z::boolean().optional()),
                ("atRisk", at_risk_input().optional()),
                ("allowDifferentOwners", owner("allowDifferentOwners").optional()),
                ("ownerFollowsContact", owner("ownerFollowsContact").optional()),
                ("contactOwnerFollows", owner("contactOwnerFollows").optional()),
            ]),
            output: settings_out(),
            tables: vec!["opportunity_settings"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
            copy: configuration(),
            examples: vec![
                json!({ "severalOpen": true }),
                json!({ "severalOpen": false }),
                json!({ "atRisk": { "slipsHigh": 3, "daysHigh": 21 } }),
                json!({ "allowDifferentOwners": false }),
                json!({ "ownerFollowsContact": true, "contactOwnerFollows": true }),
            ],
            handler: handler(settings_update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.settings.get",
            title: "Read the Opportunities settings",
            description: "The Sub-account's Opportunities settings: whether a Contact may have several open Opportunities in one pipeline, when the forecast calls an open Opportunity at risk (atRisk), and how an Opportunity's owner and its primary Contact's owner go together (allowDifferentOwners, ownerFollowsContact, contactOwnerFollows).",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: settings_out(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(settings_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.money-held.get",
            title: "Check Opportunities for values",
            description: "Whether any of this Sub-account's Opportunities has a value in its currency, those in the trash too. Its currency can change only while none has (clients.update asks this as part of itself).",
            input: z::object(Vec::<(&str, Schema)>::new()),
            output: z::object([("held", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(money_held),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "opportunities.estimate-value.fill",
            title: "Fill an Opportunity's value from its accepted estimate",
            description: "The platform's own job: once an estimate made for an Opportunity is accepted, its total becomes the Opportunity's value when that is empty. A value someone gave stays.",
            input: event_job_input(),
            output: z::object([("filled", z::boolean())]),
            tables: vec!["records", "opportunities"],
            action_class: ActionClass::Reversible,
            principals: vec![PrincipalKind::System],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            platform_calls: vec!["payments.estimates.get"],
            on_events: vec!["payments.estimate.accepted"],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "payments.estimate.accepted", "recordKind": "estimate", "recordId": EXAMPLE_ID })],
            handler: handler(value_from_estimate),
            ..Tool::default()
        }),
    ]
}
