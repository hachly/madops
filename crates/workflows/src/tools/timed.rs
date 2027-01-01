// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Mutex;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::event_job_input;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::Place;
use madops_base::record::access::workflow_sees;
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, query_records};
use madops_base::record::kinds::standard_values;
use madops_base::record::smart_lists::load_smart_list;
use madops_base::record::state::{RecordInfo, Taken, find_records, take_again, take_records};
use madops_base::record::util::{EXAMPLE_ID, derived_id};
use madops_base::seams::engine::{due_event, take_due};
use madops_base::shared::wall_clock::is_time_zone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::visibility::sees_everything;
use madops_base::z;
use serde_json::{Value, json};

use crate::js::Obj;
use crate::catalogue::NAME_READS;
use crate::listen::Firing;
use crate::publishing::enrolled_kind;
use crate::running::RecordOf;
use crate::schemas::{id, key};
use crate::store::{db_of, parse_definition_value, readable};
use crate::timed::{TIMED_KINDS, TIMED_TOOL, ZONE_READ, dates_of, keep_timed_event, next_after, next_scheduled, once_by_date, options_of, place_zone_of, replan_dates, replan_in_zone, stale_of, still_at, timed_key, timed_now, workflow_zone};
use crate::tools::appointments::date_came_again;
use crate::tools::common::{MODULE, workflow_tool};
use crate::tools::running::{Listener, enrol_one, filter_holds, workflow_sight};

const NOT_COPIED: &str = "It acts on Enrollments, which are never copied.";

pub const ZONE_CHANGED: &str = "clients.time-zone.changed";
const CLIENT_READ: &str = "clients.get";

const LEEWAY_MS: i64 = 60_000;

fn text_of(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(v)) if !v.is_empty() => Some(v.clone()),
        _ => None,
    }
}

fn list_gone(ctx: &Ctx, workflow_id: &str, name: &str) {
    let data = json!({
        "workflowId": workflow_id,
        "attention": {
            "key": format!("workflow-schedule-list:{workflow_id}"),
            "kind": "workflow-schedule-list",
            "title": format!("{name}: its schedule's smart list is missing"),
            "detail": "Nobody is enrolled. Choose another smart list and publish it again.",
            "about": { "kind": "workflow", "id": workflow_id },
            "fix": { "label": format!("Edit {name}"), "tool": "workflows.update", "input": { "id": workflow_id }, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("automation/workflows/{workflow_id}")) },
            "right": { "module": MODULE, "action": "edit" },
        },
    });
    ctx.activity.event(BusinessEventInput::new("workflows.schedule.list-missing", data.as_object().cloned().unwrap_or_default()));
}

fn skipped_in_trash(ctx: &Ctx, workflow_id: &str, trigger_id: &str, at: i64, kind: &str, ids: &[String]) {
    let skipped: Vec<Value> = ids.iter().map(|id| json!({ "recordKind": kind, "recordId": id, "reason": "in-trash" })).collect();
    let data = json!({ "workflowId": workflow_id, "triggerId": trigger_id, "at": iso_ms(at), "skipped": skipped });
    ctx.activity.event(BusinessEventInput::new("workflows.schedule.skipped", data.as_object().cloned().unwrap_or_default()));
}

async fn list_ids(ctx: &Ctx, place: &Place, kind: &str, filter: Option<&Value>) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let all = sees_everything();
    let env = filter_env(db, place, kind, Reader::Visibility(&all), FilterEnvOptions::default()).await?;
    let mut out: Vec<String> = Vec::new();
    let mut offset = 0i64;
    loop {
        let options = QueryOptions { filter, limit: Some(1000), offset: Some(offset), ..QueryOptions::default() };
        let page = query_records(db, &env, &all, &options).await?;
        let got = page.ids.len();
        out.extend(page.ids);
        if got < 1000 {
            break;
        }
        offset += 1000;
    }
    Ok(out)
}

struct Fire<'a> {
    ctx: &'a Ctx,
    place: Place,
    listener: Listener,
    definition: Value,
    trigger: Value,
    live: bool,
    at: i64,
    event_id: String,
    sees: madops_base::record::access::SeesRecord,
    sight: crate::tools::running::Sight,
    enrolled: Vec<Value>,
}

impl Fire<'_> {
    async fn taken(&self, ids: &[String]) -> Result<Found, Error> {
        let db = db_of(self.ctx)?;
        if self.live {
            take_records(db, &self.place, ids, &[]).await?;
        }
        Ok(Found(find_records(db, &self.place, ids, false).await?.into_iter().collect()))
    }

    async fn enrol(&mut self, record: &RecordInfo, facts: Obj, values: Option<BTreeMap<String, Vec<String>>>) -> Result<(), Error> {
        if !self.live || self.trigger["start"].is_null() || record.deleted_at.is_some() || !(self.sees)(record.owner_id.as_deref(), &record.follower_ids) {
            return Ok(());
        }
        let kind = self.trigger.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        let firing = Firing { kind: kind.clone(), record_kind: Some(record.kind.clone()), record_id: Some(record.id.clone()), facts, values, ..Firing::default() };
        let shown = self.sight.seen(&firing).await?;
        if kind != "schedule" && !filter_holds(&self.sight, self.trigger.get("filter"), &shown).await? {
            return Ok(());
        }
        let trigger_id = self.trigger.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let at = iso_ms(self.at);
        let event_id = if kind == "schedule" { derived_id(&["workflows.schedule", &self.listener.id, &trigger_id, &at, &record.id]) } else { self.event_id.clone() };
        let mut facts = shown.facts.clone();
        facts.insert("eventId".into(), json!(event_id));
        facts.insert("at".into(), json!(at));
        let again = if once_by_date(&self.trigger) { date_came_again(self.ctx, &self.listener.id, &self.definition, &self.trigger, &record.id).await? } else { None };
        if let Some(id) = again {
            self.enrolled.push(json!({ "workflowId": self.listener.id, "triggerId": trigger_id, "recordId": record.id, "enrollmentId": id }));
            return Ok(());
        }
        let made = enrol_one(self.ctx, &self.listener, &self.definition, &self.trigger, Some(RecordOf { id: record.id.clone(), kind: record.kind.clone() }), facts, &event_id, shown.needs.as_deref(), None, None).await?;
        if let Some(made) = made {
            self.enrolled.push(json!({ "workflowId": self.listener.id, "triggerId": trigger_id, "recordId": record.id, "enrollmentId": made.id }));
        }
        Ok(())
    }

    fn out(&self) -> Value {
        json!({ "enrolled": self.enrolled })
    }
}

struct Found(Vec<(String, RecordInfo)>);

impl Found {
    fn get(&self, id: &str) -> Option<&RecordInfo> {
        self.0.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    fn has(&self, id: &str) -> bool {
        self.get(id).is_some()
    }
}

async fn fire(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let none = |ctx: &Ctx| kept(ctx, json!({ "enrolled": [] }));
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    if !take_due(db, &event_id).await? {
        return Ok(none(&ctx));
    }
    let data = input.get("data").cloned().unwrap_or_else(|| json!({}));
    let workflow_id = text_of(data.get("workflowId"));
    let trigger_id = text_of(data.get("triggerId"));
    let at_text = text_of(data.get("at")).unwrap_or_else(|| input.get("occurredAt").and_then(Value::as_str).unwrap_or("").to_owned());
    let at = date_parse(&at_text);
    let (Some(sub), Some(workflow_id), Some(trigger_id), Some(at)) = (ctx.tenant.sub_account_id.clone(), workflow_id, trigger_id, at) else { return Ok(none(&ctx)) };
    let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
    let rows = db
        .query(
            "SELECT w.id, w.name, w.status, w.live_version, v.definition FROM workflows w
           JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
          WHERE w.account_id = $1 AND w.sub_account_id = $2 AND w.id = $3 AND w.status IN ('published', 'paused') AND w.deleted_at IS NULL",
            &[Param::from(&place.account_id), Param::from(&sub), Param::from(&workflow_id)],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(none(&ctx)) };
    let listener = Listener::from_row(row);
    let name = row.string("name");
    let definition = parse_definition_value(&listener.definition)?;
    let trigger = crate::definition::triggers_of(&definition)
        .into_iter()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(trigger_id.as_str()) && t.get("kind").and_then(Value::as_str).is_some_and(|k| TIMED_KINDS.contains(&k)));
    let Some(trigger) = trigger else { return Ok(none(&ctx)) };
    let live = row.string("status") == "published";
    let place_zone = place_zone_of(&ctx).await?;
    let came = at <= timed_now() + LEEWAY_MS;
    let sees = workflow_sees(db, &place.account_id, &listener.id).await?;
    let sight = workflow_sight(&ctx, &place, &listener, &definition).await?;
    let kind = trigger.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
    let options = options_of(&trigger);
    let timed_data = |record_id: Option<&str>| -> Obj {
        let mut data = Obj::new();
        data.insert("workflowId".into(), json!(listener.id));
        data.insert("triggerId".into(), json!(trigger_id));
        if let Some(record_id) = record_id {
            data.insert("recordId".into(), json!(record_id));
        }
        data
    };
    let mut fire = Fire {
        ctx: &ctx,
        place: place.clone(),
        listener: listener.clone(),
        definition: definition.clone(),
        trigger: trigger.clone(),
        live,
        at,
        event_id: event_id.clone(),
        sees,
        sight,
        enrolled: Vec::new(),
    };

    if kind == "schedule" {
        let zone = workflow_zone(&definition, place_zone.as_deref());
        let next = next_scheduled(&options, &zone, at - LEEWAY_MS);
        if input.get("missed") == Some(&Value::Bool(true)) || !came || next.is_none_or(|next| (next - at).abs() > LEEWAY_MS) {
            keep_timed_event(db, &timed_key(&listener.id, &trigger_id, None), next_scheduled(&options, &zone, timed_now()), timed_data(None), None, None).await?;
            return Ok(none(&ctx));
        }
        let list_id = text_of(options.get("smartListId"));
        let list = match (&list_id, live) {
            (Some(list_id), true) => load_smart_list(db, &place, list_id, false).await?.filter(|l| l.deleted_at.is_none()).map(|l| (l.kind, l.filter)),
            (None, true) => trigger.get("filter").filter(|f| !f.is_null()).map(|filter| ("contact".to_owned(), Some(filter.clone()))),
            _ => None,
        };
        if live && list.is_none() {
            list_gone(&ctx, &listener.id, &name);
        } else if let Some((list_kind, list_filter)) = &list {
            let fire_ref = &fire;
            let found_in_trash: Mutex<Vec<RecordInfo>> = Mutex::new(Vec::new());
            let in_trash_ref = &found_in_trash;
            let records = take_again(
                db,
                "The workflow's smart list kept changing as its scheduled start read it. It starts again shortly.",
                || async move {
                    let ids = list_ids(fire_ref.ctx, &fire_ref.place, list_kind, list_filter.as_ref()).await?;
                    let found = fire_ref.taken(&ids).await?;
                    if let Ok(mut seen) = in_trash_ref.lock() {
                        for (_, record) in found.0.iter().filter(|(_, record)| record.deleted_at.is_some()) {
                            if !seen.iter().any(|s| s.id == record.id) {
                                seen.push(record.clone());
                            }
                        }
                    }
                    if !found.0.iter().any(|(_, record)| record.deleted_at.is_some()) {
                        return Ok(Taken::Done(found));
                    }
                    let now = list_ids(fire_ref.ctx, &fire_ref.place, list_kind, list_filter.as_ref()).await?;
                    Ok(if now.iter().any(|id| !found.has(id)) { Taken::MovedSince } else { Taken::Done(found) })
                },
                None,
            )
            .await?;
            let mut facts = Obj::new();
            facts.insert("runAt".into(), json!(iso_ms(at)));
            for (_, record) in &records.0 {
                fire.enrol(record, facts.clone(), None).await?;
            }
            let in_trash: Vec<String> = found_in_trash
                .into_inner()
                .unwrap_or_default()
                .into_iter()
                .filter(|r| records.get(&r.id).is_none_or(|now| now.deleted_at.is_some()) && (fire.sees)(r.owner_id.as_deref(), &r.follower_ids))
                .map(|r| r.id)
                .collect();
            if !in_trash.is_empty() {
                skipped_in_trash(&ctx, &listener.id, &trigger_id, at, list_kind, &in_trash);
            }
        }
        keep_timed_event(db, &timed_key(&listener.id, &trigger_id, None), next_after(&trigger, &definition, None, at, place_zone.as_deref()), timed_data(None), None, None).await?;
        let out = fire.out();
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    }

    let Some(record_id) = text_of(data.get("recordId")) else { return Ok(none(&ctx)) };
    let finish = |fire: &Fire<'_>| if ctx.activity.recorded() { fire.out() } else { kept(&ctx, fire.out()) };
    if kind == "opportunity.stale" {
        let key = timed_key(&listener.id, &trigger_id, Some(&record_id));
        if !came {
            keep_timed_event(db, &key, Some(at), timed_data(Some(&record_id)), Some("opportunity"), Some(&record_id)).await?;
            return Ok(none(&ctx));
        }
        if stale_of(db, &place, &trigger, Some(std::slice::from_ref(&record_id))).await?.len() == 1 {
            let found = fire.taken(std::slice::from_ref(&record_id)).await?;
            if let Some(record) = found.get(&record_id) {
                let pick = |name: &str| options.get(name).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
                let mut facts = Obj::new();
                facts.insert("opportunityId".into(), json!(record_id));
                facts.insert("pipelineId".into(), pick("pipelineId"));
                facts.insert("stageId".into(), pick("stageId"));
                facts.insert("days".into(), pick("days"));
                fire.enrol(record, facts, None).await?;
            }
        }
        return Ok(finish(&fire));
    }
    let dated = dates_of(db, &place, &definition, &trigger, Some(std::slice::from_ref(&record_id)), place_zone.as_deref()).await?.into_iter().next();
    let key = timed_key(&listener.id, &trigger_id, Some(&record_id));
    let record_kind = enrolled_kind(&trigger);
    if let Some(dated) = &dated
        && (!still_at(&trigger, dated, at) || !came)
    {
        replan_dates(db, &place, &listener.id, &definition, &trigger, std::slice::from_ref(&record_id), place_zone.as_deref()).await?;
        return Ok(none(&ctx));
    }
    if let Some(dated) = &dated
        && still_at(&trigger, dated, at)
    {
        let found = fire.taken(std::slice::from_ref(&record_id)).await?;
        if let Some(record) = found.get(&record_id) {
            let field = options.get("field").cloned();
            let mut facts = Obj::new();
            let values: Option<BTreeMap<String, Vec<String>>> = if kind == "task.due" {
                let titles = standard_values(db, &place, "task", std::slice::from_ref(&record_id), &["title".to_owned()], false).await?;
                let title = titles.get(&record_id).and_then(|v| v.get("title")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
                facts.insert("taskId".into(), json!(record_id));
                facts.insert("dueAt".into(), json!(dated.value));
                facts.insert("title".into(), title);
                Some(BTreeMap::from([("dueAt".to_owned(), vec!["dueAt".to_owned()]), ("title".to_owned(), vec!["title".to_owned()])]))
            } else {
                facts.insert("field".into(), field.clone().filter(|f| !f.is_null()).unwrap_or(Value::Null));
                facts.insert("date".into(), json!(madops_base::shared::js::slice(&dated.value, 0, Some(10))));
                match &field {
                    Some(Value::String(field)) => Some(BTreeMap::from([("date".to_owned(), vec![field.clone()])])),
                    _ => None,
                }
            };
            fire.enrol(record, facts, values).await?;
        }
        keep_timed_event(db, &key, next_after(&trigger, &definition, Some(dated), at, place_zone.as_deref()), timed_data(Some(&record_id)), Some(&record_kind), Some(&record_id)).await?;
    }
    Ok(finish(&fire))
}

async fn zone_changed(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let none = |ctx: &Ctx| kept(ctx, json!({ "workflows": 0 }));
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Ok(none(&ctx)) };
    let db = db_of(&ctx)?;
    let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
    let rows = db
        .query(
            "SELECT w.id, w.live_version, v.definition FROM workflows w
           JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
          WHERE w.account_id = $1 AND w.sub_account_id = $2 AND w.status IN ('published', 'paused') AND w.deleted_at IS NULL
            AND EXISTS (SELECT 1 FROM jsonb_array_elements(coalesce(v.definition -> 'triggers', '[]')) t WHERE t ->> 'kind' IN ('schedule', 'record.date'))",
            &[Param::from(&place.account_id), Param::from(&sub)],
        )
        .await?;
    if rows.is_empty() {
        return Ok(none(&ctx));
    }
    let zone = match ctx.tools().call(CLIENT_READ, json!({ "id": sub })).await? {
        CallResult::Ok { data, .. } => data.get("timeZone").cloned(),
        CallResult::Err(error) => {
            if error.code != ErrorCode::UnknownTool {
                return Err(Error::Tool(error));
            }
            None
        }
    };
    let Some(Value::String(zone)) = zone.filter(|z| z.as_str().is_some_and(is_time_zone)) else { return Ok(none(&ctx)) };
    for row in rows.iter().map(Listener::from_row) {
        let Some(definition) = readable(parse_definition_value(&row.definition))? else { continue };
        replan_in_zone(db, &place, &row.id, &definition, Some(&zone)).await?;
    }
    Ok(kept(&ctx, json!({ "workflows": rows.len() })))
}

pub fn tools() -> Vec<Tool> {
    let fire_tool = workflow_tool(Tool {
        name: TIMED_TOOL,
        title: "Start a workflow on its schedule or a date",
        description: "Starts a workflow whose schedule or date trigger came due: a schedule enrols every Record of its smart list the workflow sees, a date its Record while the date still holds; then keeps the next start. The engine hands it each due event; only the platform calls it.",
        input: due_event(),
        output: z::object([("enrolled", z::array(z::object([("workflowId", id()), ("triggerId", key()), ("recordId", id()), ("enrollmentId", id())])))]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("An Enrollment a trigger started is ended with workflows.enrollments.remove."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        platform_calls: [&[ZONE_READ][..], &NAME_READS].concat(),
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "workflows.timed.due", "recordKind": null, "recordId": null, "data": { "workflowId": EXAMPLE_ID, "triggerId": "schedule" }, "activityId": null, "occurredAt": "2026-11-06T09:00:00.000Z" })],
        handler: handler(fire),
        ..Tool::default()
    });
    let zone_tool = workflow_tool(Tool {
        name: "workflows.timed.zone-changed",
        title: "Plan schedules again in the Sub-account's new time zone",
        description: "For the platform's event relay only, once a Sub-account's time zone changes: plans again, in its zone as it is now, the next start of each schedule of its live workflows that keep no zone of their own, of each date trigger on the Sub-account's time, and of each date trigger on the Contact's time for a Contact who keeps no zone of her own and whose phone number implies none.",
        input: event_job_input(),
        output: z::object([("workflows", z::number().int())]),
        tables: vec!["engine.scheduled_event"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("The next starts follow the zone again when it changes again."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        on_events: vec![ZONE_CHANGED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: vec![CLIENT_READ],
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ZONE_CHANGED, "recordKind": "client", "recordId": EXAMPLE_ID })],
        handler: handler(zone_changed),
        ..Tool::default()
    });
    vec![fire_tool, zone_tool]
}
