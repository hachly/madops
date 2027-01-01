// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms, same_value, stringify};
use madops_base::record::{
    FieldDef, FollowTally, LoadFields, Place, RecordInfo, RecordMerge, SaveOptions, SharedState, StateChange, TagRow, UndoItem, UndoLine, apply_values, bump_versions, can_see,
    check_required, default_owner, ensure_tags, fills_in, find_records, hidden_keys, invalid, json_object, load_fields, not_found, place_today, record_follow_ons, record_lines, require_staff, rows,
    save_states, sees_record, state_of, tag_names, take_records, text, user_in_sub_account,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use serde_json::{Value, json};

use crate::store::{
    KIND, OpportunityRow, OpportunityState, PIPELINE_KIND, PipelineRow, StageRow, Typed, defs_of, empty_state, fixed_defs, hold_pipelines, insert_opportunity, load_pipeline, load_pipelines,
    load_rows, load_settings, lock_contacts_open, log_opportunity, open_for, settings_of, stage_anywhere, with_slips, write_typed,
};

pub fn event(type_: &str, id: &str, data: Value) -> BusinessEventInput {
    BusinessEventInput { record_kind: Some(KIND.to_owned()), record_id: Some(id.to_owned()), ..BusinessEventInput::new(type_, json_object(&data)) }
}

pub fn log_new_tag(ctx: &Ctx, tag: &TagRow) {
    ctx.activity.change(madops_base::context::ChangeLine::new(
        "tag",
        &tag.id,
        None,
        Some(json_object(&json!({ "id": tag.id, "name": tag.name, "color": tag.color, "category": tag.category, "deletedAt": tag.deleted_at }))),
        None,
        tag.version,
    ));
}

pub async fn fields_for(ctx: &Ctx, db: &Db, place: &Place) -> Result<(Vec<FieldDef>, BTreeSet<String>), Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    Ok((defs, hidden))
}

fn stage_names(p: &PipelineRow) -> String {
    p.state.stages.iter().map(|s| s.name.clone()).collect::<Vec<_>>().join(", ")
}

pub async fn check_stage<'a>(db: &Db, place: &Place, p: &'a PipelineRow, stage_id: &str, path: &str) -> Result<&'a StageRow, Error> {
    if let Some(stage) = p.state.stages.iter().find(|s| s.id == stage_id) {
        return Ok(stage);
    }
    let other = stage_anywhere(db, place, stage_id).await?;
    let message = match other {
        Some(other) => format!("The stage \"{}\" is not a stage of \"{}\"; choose one of {}.", other.name, p.state.name, stage_names(p)),
        None => format!("There is no stage {stage_id} in \"{}\"; choose one of {}.", p.state.name, stage_names(p)),
    };
    Err(invalid(path, message).into())
}

pub async fn hold_linked(db: &Db, place: &Place, ids: &[Option<String>]) -> Result<(), Error> {
    let ids: Vec<String> = ids.iter().flatten().cloned().collect();
    take_records(db, place, &ids, &[]).await
}

pub async fn check_linked(ctx: &Ctx, place: &Place, id: &str, kind: &str) -> Result<(), Error> {
    let db = madops_base::record::db_of(ctx)?;
    let record = find_records(db, place, &[id.to_owned()], false).await?.get(id).cloned();
    match record {
        Some(r) if r.kind == kind && r.deleted_at.is_none() && can_see(ctx, Some(&r.id), r.owner_id.as_deref(), &r.follower_ids) => Ok(()),
        _ => Err(not_found().into()),
    }
}

pub fn needs_for(contact_id: Option<&str>, company_id: Option<&str>) -> Result<(), Error> {
    if contact_id.is_none() && company_id.is_none() {
        return Err(invalid("contactId", "Choose the Contact or Company this Opportunity is for.").with_next("Give contactId or companyId.").into());
    }
    Ok(())
}

pub async fn refuse_second_open(ctx: &Ctx, place: &Place, contact_id: Option<&str>, pipeline_id: &str, except: Option<&str>, path: &str) -> Result<(), Error> {
    let Some(contact_id) = contact_id else { return Ok(()) };
    if ctx.tenant.principal.kind == PrincipalKind::Import {
        return Ok(());
    }
    let db = madops_base::record::db_of(ctx)?;
    lock_contacts_open(db, place, &[Some(contact_id.to_owned())]).await?;
    if settings_of(db, place).await?.several_open {
        return Ok(());
    }
    let Some(open) = open_for(db, place, &[contact_id.to_owned()], pipeline_id, except).await?.into_iter().next() else { return Ok(()) };
    let record = find_records(db, place, std::slice::from_ref(&open.id), false).await?.get(&open.id).cloned();
    let named = match record {
        Some(record) if sees_record(ctx, place, &record).await? => format!("the open Opportunity \"{}\" ({})", open.name, open.id),
        _ => "an open Opportunity".to_owned(),
    };
    let refused = invalid(path, format!("This Contact already has {named} in this pipeline, and the Sub-account allows one per Contact."));
    Err(ToolError { reason: Some("one-open-opportunity".to_owned()), ..refused }.into())
}

pub async fn checked_value(db: &Db, place: &Place, value: &Value, path: &str) -> Result<(i64, String), Error> {
    let currency = settings_of(db, place).await?.currency;
    let micros = value.get("amountMicros").and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && *n >= 0.0);
    let Some(micros) = micros.filter(|_| value.is_object()) else {
        return Err(invalid(path, "The value is an amount of 0 or more.")
            .with_next("Give { amountMicros, currency? }: a whole number of millionths up to 9007199254740991, such as 5000000000 for 5,000.")
            .into());
    };
    if let Some(given) = value.get("currency") {
        if given.as_str() != Some(currency.as_str()) {
            return Err(invalid(format!("{path}.currency"), format!("Values are in the Sub-account's currency, {currency}; {} is refused.", stringify(given))).into());
        }
    }
    Ok((micros as i64, currency))
}

pub async fn checked_lost_reason(db: &Db, place: &Place, given: &str, path: &str) -> Result<String, Error> {
    let reasons = settings_of(db, place).await?.lost_reasons;
    let wanted = js::to_lower(given);
    match reasons.iter().find(|r| js::to_lower(r) == wanted) {
        Some(reason) => Ok(reason.clone()),
        None => {
            let listed = if reasons.is_empty() { "there are none yet".to_owned() } else { reasons.join(", ") };
            Err(invalid(path, format!("\"{given}\" is not one of the lost reasons: {listed}.")).into())
        }
    }
}

fn won_of(t: Option<&Typed>, deleted: bool) -> Value {
    match t {
        Some(t) if !deleted && t.status == "won" && t.closed_on.is_some() => {
            json!({ "amountMicros": t.amount_micros, "currency": t.currency, "closedOn": t.closed_on, "pipelineId": t.pipeline_id })
        }
        _ => Value::Null,
    }
}

#[derive(Clone, Debug)]
pub struct MetricSide {
    pub typed: Option<Typed>,
    pub deleted: bool,
    pub owner_id: Option<Option<String>>,
}

impl MetricSide {
    pub fn new(typed: Option<Typed>, deleted: bool) -> Self {
        MetricSide { typed, deleted, owner_id: None }
    }

    pub fn owned(typed: Option<Typed>, deleted: bool, owner_id: Option<String>) -> Self {
        MetricSide { typed, deleted, owner_id: Some(owner_id) }
    }
}

fn closed_of(side: &MetricSide, owner_id: Option<&str>) -> Value {
    let Some(t) = &side.typed else { return Value::Null };
    if side.deleted || (t.status != "won" && t.status != "lost") || t.closed_on.is_none() {
        return Value::Null;
    }
    let owner = match &side.owner_id {
        None => owner_id.map(str::to_owned),
        Some(o) => o.clone(),
    };
    json!({
        "status": t.status,
        "closedOn": t.closed_on,
        "lostReason": if t.status == "lost" { t.lost_reason.clone() } else { None },
        "pipelineId": t.pipeline_id,
        "ownerId": owner,
    })
}

fn contact_of(before: &MetricSide, after: &MetricSide) -> Option<String> {
    after.typed.as_ref().and_then(|t| t.contact_id.clone()).or_else(|| before.typed.as_ref().and_then(|t| t.contact_id.clone()))
}

pub fn metric_events(id: &str, before: &MetricSide, after: &MetricSide, owner_id: Option<&str>) -> Vec<BusinessEventInput> {
    let mut out = Vec::new();
    let was = won_of(before.typed.as_ref(), before.deleted);
    let now = won_of(after.typed.as_ref(), after.deleted);
    if !same_value(&was, &now) {
        let data = json!({ "opportunityId": id, "ownerId": owner_id, "contactId": contact_of(before, after), "before": was, "after": now });
        out.push(event("opportunities.won-revenue", id, data));
    }
    let was = closed_of(before, owner_id);
    let now = closed_of(after, owner_id);
    let contact_id = contact_of(before, after);
    let before_contact = before.typed.as_ref().and_then(|t| t.contact_id.clone());
    if !(same_value(&was, &now) && (now.is_null() || before_contact == contact_id)) {
        out.push(event("opportunities.closed-changed", id, json!({ "opportunityId": id, "contactId": contact_id, "before": was, "after": now })));
    }
    out
}

pub fn won_revenue_event(ctx: &Ctx, id: &str, before: &MetricSide, after: &MetricSide, owner_id: Option<&str>) {
    for e in metric_events(id, before, after, owner_id) {
        ctx.activity.event(e);
    }
}

#[derive(Default)]
pub struct Extras<'a> {
    pub owner_id: Option<String>,
    pub follower_ids: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub fields: Option<JsonObject>,
    pub tally: Option<&'a mut FollowTally>,
    pub told: Option<&'a mut HashSet<String>>,
}

async fn new_owner(ctx: &Ctx, db: &Db, place: &Place, contact_id: Option<&str>) -> Result<Option<String>, Error> {
    if let Some(contact_id) = contact_id {
        let contact = find_records(db, place, &[contact_id.to_owned()], false).await?.get(contact_id).cloned();
        if let Some((None, Some(owner))) = contact.map(|c| (c.deleted_at, c.owner_id)) {
            if user_in_sub_account(db, place, &owner).await?.ok {
                return Ok(Some(owner));
            }
        }
    }
    Ok(default_owner(ctx))
}

pub async fn add_opportunity(ctx: &Ctx, db: &Db, place: &Place, given: Typed, extras: Extras<'_>, path: &str) -> Result<String, Error> {
    let typed = Typed { close_date_slips: 0, close_date_slip_days: 0, close_date_last: given.expected_close_date.clone(), ..given };
    let (defs, hidden) = fields_for(ctx, db, place).await?;
    let fields = apply_values(&defs, &JsonObject::new(), &extras.fields.clone().unwrap_or_default(), &hidden, &format!("{path}fields"))?;
    if fills_in(ctx) {
        check_required(&defs, &fields, &format!("{path}fields"), None)?;
    }
    let names = tag_names(&extras.tags.clone().unwrap_or_default(), &format!("{path}tags"))?;
    if let Some(owner) = extras.owner_id.as_deref().filter(|o| !o.is_empty()) {
        require_staff(db, place, owner, &format!("{path}ownerId")).await?;
    }
    let follower_ids = checked_followers(db, place, &extras.follower_ids.clone().unwrap_or_default(), &format!("{path}followerIds")).await?;
    let id = new_id();
    let record = insert_opportunity(db, place, &id, &typed).await?;
    let mut version = record.version;
    let mut shared = empty_state();
    shared.owner_id = match &extras.owner_id {
        Some(owner) => Some(owner.clone()),
        None => new_owner(ctx, db, place, typed.contact_id.as_deref()).await?,
    };
    shared.fields = fields;
    shared.follower_ids = follower_ids.clone();
    let Extras { tally, told, .. } = extras;
    if shared.owner_id.is_some() || !follower_ids.is_empty() || !names.is_empty() || !shared.fields.is_empty() {
        let tags = ensure_tags(db, place, &names, &mut |tag| log_new_tag(ctx, tag)).await?;
        let mut tag_ids: Vec<String> = Vec::new();
        for t in tags {
            if !tag_ids.contains(&t.id) {
                tag_ids.push(t.id);
            }
        }
        tag_ids.sort();
        shared.tag_ids = tag_ids;
        let defs_of = fixed_defs(defs.clone());
        let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of, SaveOptions::default()).await?;
        version = lines.iter().find(|l| l.record_id == id).map_or(version, |l| l.version_after);
        record_follow_ons(ctx, &lines, std::slice::from_ref(&id), tally);
    }
    log_opportunity(ctx, &id, None, &OpportunityState { typed: typed.clone(), shared: shared.clone(), version });
    ctx.activity.event(event(
        "opportunities.created",
        &id,
        json!({ "opportunityId": id, "pipelineId": typed.pipeline_id, "stageId": typed.stage_id, "contactId": typed.contact_id, "companyId": typed.company_id }),
    ));
    won_revenue_event(ctx, &id, &MetricSide::new(None, false), &MetricSide::new(Some(typed.clone()), false), shared.owner_id.as_deref());
    followers_added(ctx, &id, &[], &follower_ids, told);
    Ok(id)
}

pub async fn checked_followers(db: &Db, place: &Place, ids: &[String], path: &str) -> Result<Vec<String>, Error> {
    for (i, id) in ids.iter().enumerate() {
        require_staff(db, place, id, &format!("{path}.{i}")).await?;
    }
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    Ok(out)
}

pub fn followers_added(ctx: &Ctx, id: &str, before: &[String], after: &[String], mut told: Option<&mut HashSet<String>>) {
    for user_id in after {
        if before.contains(user_id) || told.as_ref().is_some_and(|t| t.contains(user_id)) {
            continue;
        }
        if let Some(t) = told.as_deref_mut() {
            t.insert(user_id.clone());
        }
        ctx.activity.event(event("records.follower.added", id, json!({ "userId": user_id, "recordId": id, "kind": KIND })));
    }
}

pub async fn save_opportunity(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    current: (&RecordInfo, &OpportunityRow),
    given: Typed,
    shared: SharedState,
    defs: &[FieldDef],
    tally: Option<&mut FollowTally>,
) -> Result<Option<i64>, Error> {
    let (record, row) = current;
    let before = row.typed.clone();
    let typed = with_slips(&before, given);
    let typed_changed = !same_value(&before.to_json(), &typed.to_json());
    let defs_of = fixed_defs(defs.to_vec());
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of, SaveOptions::default()).await?;
    if !typed_changed && lines.is_empty() {
        return Ok(None);
    }
    let version = match lines.iter().find(|l| l.record_id == record.id) {
        Some(line) => line.version_after,
        None => bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1),
    };
    if typed_changed {
        write_typed(db, place, &record.id, &typed, Some(&iso_ms(ctx.now()))).await?;
        log_opportunity(
            ctx,
            &record.id,
            Some(&OpportunityState { typed: before.clone(), shared: state_of(&record.shared()), version: record.version }),
            &OpportunityState { typed: typed.clone(), shared: shared.clone(), version },
        );
        record_follow_ons(ctx, &lines, std::slice::from_ref(&record.id), tally);
    } else {
        record_lines(ctx, &lines, tally);
    }
    won_revenue_event(
        ctx,
        &record.id,
        &MetricSide::owned(Some(before), record.deleted_at.is_some(), record.owner_id.clone()),
        &MetricSide::new(Some(typed), shared.deleted_at.is_some()),
        shared.owner_id.as_deref(),
    );
    Ok(Some(version))
}

pub fn moved(t: &Typed, pipeline_id: &str, stage: &StageRow, at: &str, today: &str) -> Typed {
    let mut history = t.stage_history.clone();
    history.push(json!({ "stageId": stage.id, "enteredAt": at }));
    let mut next = Typed { pipeline_id: pipeline_id.to_owned(), stage_id: stage.id.clone(), stage_entered_at: at.to_owned(), stage_history: history, ..t.clone() };
    if stage.won && t.status == "open" {
        next.status = stage.status().to_owned();
        next.closed_on = Some(today.to_owned());
    }
    next
}

pub fn status_event(id: &str, before: &Typed, after: &Typed) -> BusinessEventInput {
    event(
        "opportunities.status-changed",
        id,
        json!({
            "opportunityId": id, "from": before.status, "status": after.status, "lostReason": after.lost_reason, "closedOn": after.closed_on,
            "pipelineId": after.pipeline_id, "value": after.amount_micros, "currency": after.currency,
        }),
    )
}

pub fn stage_event(id: &str, before: &Typed, after: &Typed) -> BusinessEventInput {
    event(
        "opportunities.stage-changed",
        id,
        json!({
            "opportunityId": id, "fromPipelineId": before.pipeline_id, "fromStageId": before.stage_id, "pipelineId": after.pipeline_id, "stageId": after.stage_id,
            "value": after.amount_micros, "currency": after.currency,
        }),
    )
}

pub async fn move_to_stages(ctx: &Ctx, db: &Db, place: &Place, pipeline_id: &str, stages: &[StageRow], moves: &[(String, String)]) -> Result<(), Error> {
    let ids: Vec<String> = moves.iter().map(|(id, _)| id.clone()).collect();
    let records = find_records(db, place, &ids, true).await?;
    let mut typed = load_rows(db, place, &ids, true).await?;
    typed.retain(|_, row| row.typed.pipeline_id == pipeline_id);
    let staying: Vec<String> = ids.into_iter().filter(|id| typed.contains_key(id)).collect();
    let bumped = bump_versions(db, place, &staying).await?;
    let at = iso_ms(ctx.now());
    let today = place_today(db, place, ctx.now()).await?;
    for (id, to) in moves {
        let (Some(record), Some(row), Some(stage)) = (records.get(id), typed.get(id), stages.iter().find(|s| s.id == *to)) else { continue };
        let next = moved(&row.typed, pipeline_id, stage, &at, &today);
        write_typed(db, place, id, &next, Some(&at)).await?;
        log_opportunity(
            ctx,
            id,
            Some(&OpportunityState { typed: row.typed.clone(), shared: state_of(&record.shared()), version: record.version }),
            &OpportunityState { typed: next.clone(), shared: state_of(&record.shared()), version: bumped.get(id).copied().unwrap_or(record.version + 1) },
        );
        if row.typed.status != next.status {
            ctx.activity.event(status_event(id, &row.typed, &next));
        }
        won_revenue_event(ctx, id, &MetricSide::new(Some(row.typed.clone()), record.deleted_at.is_some()), &MetricSide::new(Some(next.clone()), record.deleted_at.is_some()), record.owner_id.as_deref());
        ctx.activity.event(stage_event(id, &row.typed, &next));
    }
    Ok(())
}

pub const MOVING: &str = "SELECT count(*) AS n FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
  WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $3 AND r.deleted_at IS NULL";

pub async fn follow_opportunity_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    let column = match merge.kind.as_str() {
        "contact" => "contact_id",
        "company" => "company_id",
        _ => return Ok(()),
    };
    let db = madops_base::record::db_of(&ctx)?;
    let found = rows(
        db,
        &format!("SELECT id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND {column} = $3 ORDER BY id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)],
    )
    .await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let records: Vec<(String, RecordInfo)> = find_records(db, &place, &ids, true).await?.into_iter().collect();
    if merge.kind == "contact" {
        lock_contacts_open(db, &place, &[Some(merge.kept_id.clone()), Some(merge.merged_id.clone())]).await?;
    }
    let typed = load_rows(db, &place, &ids, true).await?;
    let shared = kept_contact_owner(db, &place, &merge, &records, &typed).await?;
    let record_of = |id: &str| records.iter().find(|(k, _)| k == id).map(|(_, r)| r);
    let changes: Vec<StateChange> = shared.iter().filter_map(|(id, next)| record_of(id).map(|record| StateChange { record: record.clone(), next: next.clone() })).collect();
    let saved = if changes.is_empty() {
        Vec::new()
    } else {
        let defs = defs_of(db, &place);
        save_states(db, &place, &changes, &defs, SaveOptions { follow: None, owners: Some(false) }).await?
    };
    let mut versions: HashMap<String, i64> = saved.iter().map(|l| (l.record_id.clone(), l.version_after)).collect();
    let unsaved: Vec<String> = ids.iter().filter(|id| !versions.contains_key(*id)).cloned().collect();
    for (id, version) in bump_versions(db, &place, &unsaved).await? {
        versions.insert(id, version);
    }
    for id in &ids {
        let (Some(record), Some(row)) = (record_of(id), typed.get(id)) else { continue };
        let before = row.typed.clone();
        let next = if merge.kind == "contact" {
            Typed { contact_id: Some(merge.kept_id.clone()), ..before.clone() }
        } else {
            Typed { company_id: Some(merge.kept_id.clone()), ..before.clone() }
        };
        let after = shared.iter().find(|(k, _)| k == id).map_or_else(|| state_of(&record.shared()), |(_, s)| s.clone());
        write_typed(db, &place, id, &next, Some(&iso_ms(ctx.now()))).await?;
        log_opportunity(
            &ctx,
            id,
            Some(&OpportunityState { typed: before.clone(), shared: state_of(&record.shared()), version: record.version }),
            &OpportunityState { typed: next.clone(), shared: after.clone(), version: versions.get(id).copied().unwrap_or(record.version + 1) },
        );
        followers_added(&ctx, id, &record.follower_ids, &after.follower_ids, None);
        if let Some(owner) = &after.owner_id {
            if Some(owner) != record.owner_id.as_ref() {
                ctx.activity.event(event("records.owner.assigned", id, json!({ "userId": owner, "recordId": id, "kind": KIND })));
            }
        }
        let deleted = record.deleted_at.is_some();
        won_revenue_event(&ctx, id, &MetricSide::owned(Some(before), deleted, record.owner_id.clone()), &MetricSide::new(Some(next), deleted), after.owner_id.as_deref());
    }
    Ok(())
}

async fn kept_contact_owner(db: &Db, place: &Place, merge: &RecordMerge, records: &[(String, RecordInfo)], typed: &HashMap<String, OpportunityRow>) -> Result<Vec<(String, SharedState)>, Error> {
    let mut out: Vec<(String, SharedState)> = Vec::new();
    if merge.kind != "contact" {
        return Ok(out);
    }
    let s = load_settings(db, place, false).await?.map_or(crate::store::DEFAULT_OWNERS, |s| s.owners);
    if s.allow_different_owners && !s.contact_owner_follows {
        return Ok(out);
    }
    let owner = match &merge.kept_owner_id {
        Some(owner) => owner.clone(),
        None => find_records(db, place, std::slice::from_ref(&merge.kept_id), false).await?.get(&merge.kept_id).and_then(|r| r.owner_id.clone()),
    };
    if let Some(owner) = &owner {
        if !user_in_sub_account(db, place, owner).await?.ok {
            return Ok(out);
        }
    }
    for (id, record) in records {
        let Some(row) = typed.get(id) else { continue };
        if record.deleted_at.is_some() {
            continue;
        }
        let mut next = state_of(&record.shared());
        if !s.allow_different_owners && row.typed.status == "open" {
            next.owner_id = owner.clone();
        }
        if let Some(owner) = &owner {
            if s.contact_owner_follows && Some(owner) != next.owner_id.as_ref() && !next.follower_ids.contains(owner) {
                next.follower_ids.push(owner.clone());
                next.follower_ids.sort();
            }
        }
        if !same_value(&state_of(&record.shared()).to_json(), &next.to_json()) {
            out.push((id.clone(), next));
        }
    }
    Ok(out)
}

fn typed_snapshot(value: Option<&Value>) -> Option<Typed> {
    let v = value?;
    if v.get("pipelineId").is_some_and(Value::is_string) && v.get("stageId").is_some_and(Value::is_string) { Some(Typed::from_snapshot(v)) } else { None }
}

pub async fn hold_undo_pipelines(db: Db, place: Place, lines: Vec<UndoLine>) -> Result<(), Error> {
    let mine: Vec<&UndoLine> = lines.iter().filter(|l| l.record_kind == KIND).collect();
    if mine.is_empty() {
        return Ok(());
    }
    let changed: HashSet<String> = lines.iter().filter(|l| l.record_kind == PIPELINE_KIND).map(|l| l.record_id.clone()).collect();
    let mut ids: Vec<String> = changed.iter().cloned().collect();
    let mut add = |id: String| {
        if !ids.contains(&id) {
            ids.push(id);
        }
    };
    for line in &mine {
        for state in [&line.before, &line.after] {
            if let Some(typed) = typed_snapshot(Some(state)) {
                add(typed.pipeline_id);
            }
        }
    }
    for row in load_rows(&db, &place, &mine.iter().map(|l| l.record_id.clone()).collect::<Vec<_>>(), false).await?.into_values() {
        add(row.typed.pipeline_id);
    }
    let mut lowered: Vec<String> = ids.iter().map(|i| js::to_lower(i)).collect();
    lowered.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    for id in lowered {
        if changed.contains(&id) {
            load_pipeline(&db, &place, &id, true).await?;
        } else {
            hold_pipelines(&db, &place, std::slice::from_ref(&id)).await?;
        }
    }
    Ok(())
}

pub async fn after_opportunity_undo(ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
    let db = madops_base::record::db_of(ctx)?;
    let mut ids: Vec<String> = Vec::new();
    for item in items {
        if !ids.contains(&item.record_id) {
            ids.push(item.record_id.clone());
        }
    }
    let records = find_records(db, place, &ids, false).await?;
    let typed = load_rows(db, place, &ids, false).await?;
    let live_now = |id: &String| records.get(id).is_some_and(|r| r.deleted_at.is_none());
    let live: Vec<&OpportunityRow> = ids.iter().filter(|id| live_now(id)).filter_map(|id| typed.get(id)).collect();
    hold_pipelines(db, place, &live.iter().map(|r| r.typed.pipeline_id.clone()).collect::<Vec<_>>()).await?;
    let mut pipeline_ids: Vec<String> = Vec::new();
    for r in &live {
        if !pipeline_ids.contains(&r.typed.pipeline_id) {
            pipeline_ids.push(r.typed.pipeline_id.clone());
        }
    }
    let pipelines: HashMap<String, PipelineRow> = load_pipelines(db, place, Some(&pipeline_ids), false).await?.into_iter().map(|p| (p.id.clone(), p)).collect();
    for row in &live {
        let p = pipelines.get(&row.typed.pipeline_id);
        match p {
            Some(p) if p.state.deleted_at.is_none() => {
                if !p.state.stages.iter().any(|st| st.id == row.typed.stage_id) {
                    return Err(invalid(
                        "entryId",
                        format!("Undoing this would put \"{}\" in a stage \"{}\" no longer has. Move it to a stage instead.", row.typed.name, p.state.name),
                    )
                    .into());
                }
            }
            _ => {
                let name = p.map_or_else(|| row.typed.pipeline_id.clone(), |p| p.state.name.clone());
                return Err(invalid(
                    "entryId",
                    format!("Undoing this would bring \"{}\" back in the pipeline \"{name}\", which is in the trash. Restore the pipeline first.", row.typed.name),
                )
                .into());
            }
        }
    }
    let open: Vec<&OpportunityRow> = ids.iter().filter_map(|id| typed.get(id).filter(|row| row.typed.status == "open" && row.typed.contact_id.is_some() && live_now(id))).collect();
    if !open.is_empty() && !settings_of(db, place).await?.several_open {
        lock_contacts_open(db, place, &open.iter().map(|o| o.typed.contact_id.clone()).collect::<Vec<_>>()).await?;
        for row in &open {
            let contact = row.typed.contact_id.clone().unwrap_or_default();
            if open_for(db, place, &[contact], &row.typed.pipeline_id, Some(&row.id)).await?.is_empty() {
                continue;
            }
            return Err(invalid(
                "entryId",
                format!(
                    "Undoing this would give the Contact of \"{}\" a second open Opportunity in its pipeline, and the Sub-account allows one per Contact. Close or move the other one first.",
                    row.typed.name
                ),
            )
            .into());
        }
    }
    for item in items {
        let (Some(record), Some(now)) = (records.get(&item.record_id), typed.get(&item.record_id)) else { continue };
        let was = typed_snapshot(item.was.as_ref()).unwrap_or_else(|| now.typed.clone());
        let was_deleted = item.was.as_ref().and_then(|w| w.get("deletedAt")).is_some_and(|d| !d.is_null());
        let was_owner = match item.was.as_ref().and_then(|w| w.get("ownerId")) {
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(Value::Null) => Some(None),
            _ => None,
        };
        let before = MetricSide { typed: Some(was), deleted: was_deleted, owner_id: was_owner };
        won_revenue_event(ctx, &record.id, &before, &MetricSide::new(Some(now.typed.clone()), record.deleted_at.is_some()), record.owner_id.as_deref());
    }
    Ok(())
}
