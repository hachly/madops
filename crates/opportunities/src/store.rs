// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::Error;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{
    FieldDef, LoadFields, OwnerChange, OwnerFollowOn, Place, RecordInfo, RecordTable, RecordUndoTarget, Restored, SaveOptions, SharedState, StateChange, TrashFollower, TrashMove,
    UndoItem, Where, bump_versions, can_see, find_records, hidden_keys, invalid, is_admin, json_object, kind_spec, load_fields, lock_records, may_do, not_found, one,
    place_currency_set, row_snapshot, rows, save_states, state_of, tag_out, tags_by_ids, text, values_by_key,
};
use madops_base::tool::{BoxFuture, RoleAction};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};
use madops_base::json::string_of as s;

pub const KIND: &str = "opportunity";
pub const PIPELINE_KIND: &str = "pipeline";
pub const MODULE: &str = "opportunities";

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn number_of(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
        Value::String(t) => t.parse::<f64>().map_or(0, |f| f as i64),
        _ => 0,
    }
}

fn place_params(place: &Place) -> [Param; 2] {
    [text(&place.sub_account_id), text(&place.account_id)]
}

#[derive(Clone, Debug, PartialEq)]
pub struct StageRow {
    pub id: String,
    pub name: String,
    pub color: Value,
    pub probability: Value,
    pub in_reports: bool,
    pub won: bool,
}

impl StageRow {
    pub fn to_json(&self) -> Value {
        let mut out = json!({ "id": self.id, "name": self.name, "color": self.color, "probability": self.probability, "inReports": self.in_reports });
        if self.won {
            out["won"] = json!(true);
        }
        out
    }

    pub fn status(&self) -> &'static str {
        if self.won { "won" } else { "open" }
    }
}

fn or_null(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

pub fn stage_row(s: &Value) -> StageRow {
    StageRow {
        id: s.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
        name: s.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
        color: or_null(s.get("color")),
        probability: or_null(s.get("probability")),
        in_reports: s.get("inReports") != Some(&Value::Bool(false)),
        won: s.get("won") == Some(&Value::Bool(true)),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineState {
    pub name: String,
    pub position: i64,
    pub stages: Vec<StageRow>,
    pub visible_to: Option<Vec<String>>,
    pub add_panel: Option<Vec<String>>,
    pub own_probability: bool,
    pub deleted_at: Option<String>,
}

impl PipelineState {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "position": self.position,
            "stages": self.stages.iter().map(StageRow::to_json).collect::<Vec<_>>(),
            "visibleTo": self.visible_to,
            "addPanel": self.add_panel,
            "ownProbability": self.own_probability,
            "deletedAt": self.deleted_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineRow {
    pub id: String,
    pub version: i64,
    pub created_at: i64,
    pub state: PipelineState,
}

const PIPELINE_COLUMNS: &str = "id, name, position, stages, visible_to, add_panel, own_probability, deleted_at, version, created_at";

fn to_pipeline(row: &Row) -> PipelineRow {
    let stages = row.value("stages");
    PipelineRow {
        id: row.string("id"),
        version: row.i64("version").unwrap_or(0),
        created_at: row.ms("created_at").unwrap_or(0),
        state: PipelineState {
            name: row.string("name"),
            position: row.i64("position").unwrap_or(0),
            stages: stages.as_array().map_or_else(Vec::new, |a| a.iter().map(stage_row).collect()),
            visible_to: strings(Some(&row.value("visible_to"))),
            add_panel: strings(Some(&row.value("add_panel"))),
            own_probability: row.bool("own_probability").unwrap_or(false),
            deleted_at: row.str("deleted_at"),
        },
    }
}

pub async fn load_pipelines(db: &Db, place: &Place, ids: Option<&[String]>, lock: bool) -> Result<Vec<PipelineRow>, Error> {
    let mut params: Vec<Param> = place_params(place).to_vec();
    if let Some(ids) = ids {
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        params.push(Param::array(&unique));
    }
    let sql = format!(
        "SELECT {PIPELINE_COLUMNS} FROM pipelines WHERE sub_account_id = $1 AND account_id = $2 {}
     ORDER BY position, created_at, id {}",
        if ids.is_none() { "" } else { "AND id = ANY ($3::uuid[])" },
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(rows(db, &sql, &params).await?.iter().map(to_pipeline).collect())
}

pub async fn hold_pipelines(db: &Db, place: &Place, ids: &[String]) -> Result<(), Error> {
    let mut wanted: Vec<String> = Vec::new();
    for id in ids {
        if !wanted.contains(id) {
            wanted.push(id.clone());
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let [sub, account] = place_params(place);
    rows(db, "SELECT id FROM pipelines WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR SHARE", &[sub, account, Param::array(&wanted)]).await?;
    Ok(())
}

pub async fn load_pipeline(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<PipelineRow>, Error> {
    Ok(load_pipelines(db, place, Some(&[id.to_owned()]), lock).await?.into_iter().next())
}

fn pipeline_params(place: &Place, id: &str, state: &PipelineState) -> Vec<Param> {
    let stages = Value::Array(state.stages.iter().map(StageRow::to_json).collect());
    vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        text(&state.name),
        Param::from(state.position),
        Param::json(&stages),
        state.visible_to.as_ref().map_or(Param::Null, |v| Param::array(v)),
        state.add_panel.as_ref().map_or(Param::Null, |v| Param::array(v)),
        Param::from(state.deleted_at.clone()),
        Param::from(state.own_probability),
    ]
}

pub async fn insert_pipeline(db: &Db, place: &Place, id: &str, state: &PipelineState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO pipelines (sub_account_id, account_id, id, name, position, stages, visible_to, add_panel, deleted_at, own_probability)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING version",
        &pipeline_params(place, id, state),
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub async fn write_pipeline(db: &Db, place: &Place, id: &str, state: &PipelineState) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE pipelines SET name = $4, position = $5, stages = $6, visible_to = $7, add_panel = $8, deleted_at = $9, own_probability = $10, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
        &pipeline_params(place, id, state),
    )
    .await?;
    match row {
        Some(row) => Ok(row.i64("version").unwrap_or(0)),
        None => Err(Error::other(format!("the pipeline {id} is gone"))),
    }
}

pub fn log_pipeline(ctx: &Ctx, id: &str, before: Option<(&PipelineState, i64)>, after: (&PipelineState, i64)) {
    let was = before.map(|(state, version)| (state.to_json(), version));
    madops_base::record::changed(ctx, PIPELINE_KIND, id, was.as_ref().map(|(v, n)| (v, *n)), (&after.0.to_json(), after.1));
}

pub fn pipeline_out(p: &PipelineRow) -> Value {
    json!({
        "id": p.id,
        "version": p.version,
        "name": p.state.name,
        "position": p.state.position,
        "stages": p.state.stages.iter().enumerate().map(|(i, s)| json!({
            "id": s.id, "name": s.name, "color": s.color, "probability": s.probability, "inReports": s.in_reports, "won": s.won, "position": i,
        })).collect::<Vec<_>>(),
        "visibleTo": p.state.visible_to,
        "ownProbability": p.state.own_probability,
        "deletedAt": p.state.deleted_at,
    })
}

pub fn sees_pipeline(p: &PipelineRow, seen: &RecordVisibility, admin: bool) -> bool {
    match &p.state.visible_to {
        _ if admin => true,
        None => true,
        Some(list) => seen.viewer_id.as_ref().is_some_and(|v| list.contains(v)) || !seen.is_limited(&p.id, p.created_at),
    }
}

pub async fn admin_here(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    is_admin(ctx, place, Some(MODULE)).await
}

pub async fn visible_pipeline(ctx: &Ctx, place: &Place, id: &str, lock: bool, trash: bool) -> Result<PipelineRow, Error> {
    let db = madops_base::record::db_of(ctx)?;
    let p = load_pipeline(db, place, id, lock).await?;
    let Some(p) = p else { return Err(not_found().into()) };
    if p.state.deleted_at.is_some() != trash || !sees_pipeline(&p, &ctx.visibility, admin_here(ctx, place).await?) {
        return Err(not_found().into());
    }
    Ok(p)
}

pub async fn pipelines_seen(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    if !may_do(ctx, place, MODULE, RoleAction::View).await? {
        return Ok(HashSet::new());
    }
    if admin_here(ctx, place).await? {
        return Ok(ids.iter().cloned().collect());
    }
    let found = load_pipelines(madops_base::record::db_of(ctx)?, place, Some(ids), false).await?;
    Ok(found.into_iter().filter(|p| sees_pipeline(p, &ctx.visibility, false)).map(|p| p.id).collect())
}

pub async fn stage_anywhere(db: &Db, place: &Place, stage_id: &str) -> Result<Option<StageRow>, Error> {
    let [sub, account] = place_params(place);
    let row = one(
        db,
        "SELECT s AS stage FROM pipelines p, jsonb_array_elements(p.stages) s WHERE p.sub_account_id = $1 AND p.account_id = $2 AND s->>'id' = $3 LIMIT 1",
        &[sub, account, text(stage_id)],
    )
    .await?;
    Ok(row.map(|r| stage_row(&r.value("stage"))))
}

fn plural_opportunities(n: i64) -> &'static str {
    if n == 1 { "y" } else { "ies" }
}

pub struct PipelineUndo;

#[async_trait]
impl RecordUndoTarget for PipelineUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::ManageSettings))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = madops_base::record::db_of(ctx)?;
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        for p in load_pipelines(db, place, Some(&ids), false).await? {
            let stage_ids: Vec<String> = p.state.stages.iter().map(|s| s.id.clone()).collect();
            let stranded = rows(
                db,
                "SELECT o.stage_id, count(*) AS n FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
         WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.pipeline_id = $3
           AND (CASE WHEN $4 THEN r.deleted_at IS NULL ELSE NOT (o.stage_id = ANY ($5::uuid[])) END)
         GROUP BY o.stage_id",
                &[text(&place.sub_account_id), text(&place.account_id), text(&p.id), Param::from(p.state.deleted_at.is_some()), Param::array(&stage_ids)],
            )
            .await?;
            let n: i64 = stranded.iter().map(|s| s.i64("n").unwrap_or(0)).sum();
            if n == 0 {
                continue;
            }
            if p.state.deleted_at.is_some() {
                return Err(invalid(
                    "entryId",
                    format!(
                        "\"{}\" holds {n} Opportunit{} added since, so it cannot go back to the trash. Move or delete {} first.",
                        p.state.name,
                        plural_opportunities(n),
                        if n == 1 { "it" } else { "them" }
                    ),
                )
                .into());
            }
            let was = items.iter().find(|i| i.record_id == p.id).and_then(|i| i.was.clone());
            let names: Vec<String> = stranded
                .iter()
                .map(|s| {
                    let stage_id = s.string("stage_id");
                    let name = was
                        .as_ref()
                        .and_then(|w| w.get("stages"))
                        .and_then(Value::as_array)
                        .and_then(|list| list.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(stage_id.as_str())))
                        .and_then(|x| x.get("name"))
                        .filter(|v| !v.is_null())
                        .map_or_else(|| stage_id.clone(), |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned));
                    format!("\"{name}\"")
                })
                .collect();
            return Err(invalid(
                "entryId",
                format!(
                    "\"{}\" would lose the stage{} {}, which {n} Opportunit{} in now. Move {} out first.",
                    p.state.name,
                    if names.len() == 1 { "" } else { "s" },
                    names.join(", "),
                    if n == 1 { "y is" } else { "ies are" },
                    if n == 1 { "it" } else { "them" }
                ),
            )
            .into());
        }
        Ok(())
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_pipeline(db, place, record_id, true).await?.map(|p| p.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(current) = load_pipeline(db, place, record_id, true).await? else {
            return Err(Error::other(format!("the pipeline {record_id} is gone")));
        };
        if state.is_null() {
            let deleted_at = match &current.state.deleted_at {
                Some(at) => at.clone(),
                None => iso_ms(database_now(db).await?),
            };
            let next = PipelineState { deleted_at: Some(deleted_at), ..current.state.clone() };
            return Ok(Restored { version: write_pipeline(db, place, record_id, &next).await?, ..Restored::default() });
        }
        let own_probability = match state.get("ownProbability") {
            Some(Value::Bool(b)) => *b,
            _ => current.state.own_probability,
        };
        let next = PipelineState {
            name: state.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            position: state.get("position").map_or(0, number_of),
            stages: state.get("stages").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().map(stage_row).collect()),
            visible_to: strings(state.get("visibleTo")),
            add_panel: strings(state.get("addPanel")),
            own_probability,
            deleted_at: s(state, "deletedAt"),
        };
        Ok(Restored { version: write_pipeline(db, place, record_id, &next).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let p = load_pipeline(db, place, record_id, false).await?;
        Ok(Some(match p {
            Some(p) => format!("it is now \"{}\" with the stages {}", p.state.name, p.state.stages.iter().map(|s| s.name.clone()).collect::<Vec<_>>().join(", ")),
            None => "it is gone".to_owned(),
        }))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Typed {
    pub name: String,
    pub pipeline_id: String,
    pub stage_id: String,
    pub stage_entered_at: String,
    pub stage_history: Vec<Value>,
    pub status: String,
    pub lost_reason: Option<String>,
    pub amount_micros: i64,
    pub currency: String,
    pub contact_id: Option<String>,
    pub company_id: Option<String>,
    pub expected_close_date: Option<String>,
    pub closed_on: Option<String>,
    pub source: Option<String>,
    pub probability: Option<i64>,
    pub close_date_slips: i64,
    pub close_date_slip_days: i64,
    pub close_date_last: Option<String>,
}

impl Typed {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "pipelineId": self.pipeline_id,
            "stageId": self.stage_id,
            "stageEnteredAt": self.stage_entered_at,
            "stageHistory": self.stage_history,
            "status": self.status,
            "lostReason": self.lost_reason,
            "amountMicros": self.amount_micros,
            "currency": self.currency,
            "contactId": self.contact_id,
            "companyId": self.company_id,
            "expectedCloseDate": self.expected_close_date,
            "closedOn": self.closed_on,
            "source": self.source,
            "probability": self.probability,
            "closeDateSlips": self.close_date_slips,
            "closeDateSlipDays": self.close_date_slip_days,
            "closeDateLast": self.close_date_last,
        })
    }

    pub fn from_snapshot(v: &Value) -> Typed {
        let int_or_zero = |key: &str| match v.get(key) {
            Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
            _ => 0,
        };
        let expected_close_date = s(v, "expectedCloseDate");
        let close_date_last = match v.get("closeDateLast") {
            None => expected_close_date.clone(),
            Some(value) => value.as_str().map(str::to_owned),
        };
        Typed {
            name: s(v, "name").unwrap_or_default(),
            pipeline_id: s(v, "pipelineId").unwrap_or_default(),
            stage_id: s(v, "stageId").unwrap_or_default(),
            stage_entered_at: s(v, "stageEnteredAt").unwrap_or_default(),
            stage_history: v.get("stageHistory").and_then(Value::as_array).cloned().unwrap_or_default(),
            status: s(v, "status").unwrap_or_default(),
            lost_reason: s(v, "lostReason"),
            amount_micros: v.get("amountMicros").map_or(0, number_of),
            currency: s(v, "currency").unwrap_or_default(),
            contact_id: s(v, "contactId"),
            company_id: s(v, "companyId"),
            expected_close_date,
            closed_on: s(v, "closedOn"),
            source: s(v, "source"),
            probability: v.get("probability").and_then(|p| p.as_i64().or_else(|| p.as_f64().map(|f| f as i64))),
            close_date_slips: int_or_zero("closeDateSlips"),
            close_date_slip_days: int_or_zero("closeDateSlipDays"),
            close_date_last,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpportunityRow {
    pub id: String,
    pub typed: Typed,
    pub status_changed_at: String,
    pub updated_at: String,
    pub forecast_probability: Value,
    pub days_since_stage_change: Value,
    pub days_since_status_change: Value,
    pub days_since_update: Value,
}

const COMPUTED: [(&str, &str); 4] = [
    ("forecastProbability", "forecast_probability"),
    ("daysSinceStageChange", "days_since_stage_change"),
    ("daysSinceStatusChange", "days_since_status_change"),
    ("daysSinceUpdate", "days_since_update"),
];

fn computed_columns() -> String {
    let spec = kind_spec(KIND);
    COMPUTED
        .iter()
        .map(|(field, name)| {
            let expression = spec.column(field).unwrap_or_else(|| panic!("record-core computes no {field} for Opportunities"));
            format!(", {expression} AS {name}")
        })
        .collect()
}

const COLUMNS: &str = "id, name, pipeline_id, stage_id, stage_entered_at, stage_history, status, lost_reason, amount_micros, currency, contact_id, company_id,
  to_char(expected_close_date, 'YYYY-MM-DD') AS expected_close_date, to_char(closed_on, 'YYYY-MM-DD') AS closed_on, source, probability,
  close_date_slips, close_date_slip_days, to_char(close_date_last, 'YYYY-MM-DD') AS close_date_last, status_changed_at, updated_at";

fn all_columns() -> String {
    format!("{COLUMNS}{}", computed_columns())
}

fn to_row(row: &Value) -> OpportunityRow {
    let get = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    let text_of = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    OpportunityRow {
        id: text_of("id").unwrap_or_default(),
        typed: Typed {
            name: text_of("name").unwrap_or_default(),
            pipeline_id: text_of("pipeline_id").unwrap_or_default(),
            stage_id: text_of("stage_id").unwrap_or_default(),
            stage_entered_at: text_of("stage_entered_at").unwrap_or_default(),
            stage_history: get("stage_history").as_array().cloned().unwrap_or_default(),
            status: text_of("status").unwrap_or_default(),
            lost_reason: text_of("lost_reason"),
            amount_micros: number_of(&get("amount_micros")),
            currency: text_of("currency").unwrap_or_default(),
            contact_id: text_of("contact_id"),
            company_id: text_of("company_id"),
            expected_close_date: text_of("expected_close_date"),
            closed_on: text_of("closed_on"),
            source: text_of("source"),
            probability: get("probability").as_i64(),
            close_date_slips: number_of(&get("close_date_slips")),
            close_date_slip_days: number_of(&get("close_date_slip_days")),
            close_date_last: text_of("close_date_last"),
        },
        status_changed_at: text_of("status_changed_at").unwrap_or_default(),
        updated_at: text_of("updated_at").unwrap_or_default(),
        forecast_probability: get("forecast_probability"),
        days_since_stage_change: get("days_since_stage_change"),
        days_since_status_change: get("days_since_status_change"),
        days_since_update: get("days_since_update"),
    }
}

pub fn with_slips(before: &Typed, next: Typed) -> Typed {
    if next.expected_close_date == before.expected_close_date {
        return Typed { close_date_slips: before.close_date_slips, close_date_slip_days: before.close_date_slip_days, close_date_last: before.close_date_last.clone(), ..next };
    }
    let last = before.close_date_last.clone();
    let date = next.expected_close_date.clone();
    let days = match (&date, &last) {
        (Some(d), Some(l)) if d > l => days_between(l, d),
        _ => 0,
    };
    Typed {
        close_date_slips: before.close_date_slips + i64::from(days > 0),
        close_date_slip_days: before.close_date_slip_days + days,
        close_date_last: date.or(last),
        ..next
    }
}

fn days_between(from: &str, to: &str) -> i64 {
    match (NaiveDate::parse_from_str(from, "%Y-%m-%d"), NaiveDate::parse_from_str(to, "%Y-%m-%d")) {
        (Ok(a), Ok(b)) => (b - a).num_days(),
        _ => 0,
    }
}

pub static OPPORTUNITY_TABLE: RecordTable<OpportunityRow> = RecordTable { table: "opportunities", columns: all_columns, convert: to_row };

pub async fn load_rows(db: &Db, place: &Place, ids: &[String], lock: bool) -> Result<HashMap<String, OpportunityRow>, Error> {
    Ok(OPPORTUNITY_TABLE.load(db, place, ids, lock).await?.into_iter().collect())
}

fn typed_params(place: &Place, id: &str, t: &Typed) -> Vec<Param> {
    vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        text(&t.name),
        text(&t.pipeline_id),
        text(&t.stage_id),
        text(&t.stage_entered_at),
        Param::json(&Value::Array(t.stage_history.clone())),
        text(&t.status),
        Param::from(t.lost_reason.clone()),
        Param::from(t.amount_micros),
        text(&t.currency),
        Param::from(t.contact_id.clone()),
        Param::from(t.company_id.clone()),
        Param::from(t.expected_close_date.clone()),
        Param::from(t.closed_on.clone()),
        Param::from(t.source.clone()),
        Param::from(t.probability),
        Param::from(t.close_date_slips),
        Param::from(t.close_date_last.clone()),
        Param::from(t.close_date_slip_days),
    ]
}

pub async fn insert_opportunity(db: &Db, place: &Place, id: &str, t: &Typed) -> Result<RecordInfo, Error> {
    let made = OPPORTUNITY_TABLE
        .insert(
            db,
            "(sub_account_id, account_id, id, name, pipeline_id, stage_id, stage_entered_at, stage_history, status, lost_reason,
       amount_micros, currency, contact_id, company_id, expected_close_date, closed_on, source, probability, close_date_slips, close_date_last, close_date_slip_days, status_changed_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $7)",
            &typed_params(place, id, t),
        )
        .await?;
    made.into_iter().next().ok_or_else(|| Error::other("a new Opportunity has no identity row"))
}

pub async fn write_typed(db: &Db, place: &Place, id: &str, t: &Typed, at: Option<&str>) -> Result<(), Error> {
    let mut params = typed_params(place, id, t);
    params.push(Param::from(at));
    rows(
        db,
        "UPDATE opportunities SET name = $4, pipeline_id = $5, stage_id = $6, stage_entered_at = $7, stage_history = $8, status = $9, lost_reason = $10,
       amount_micros = $11, currency = $12, contact_id = $13, company_id = $14, expected_close_date = $15, closed_on = $16, source = $17, probability = $18,
       close_date_slips = $19, close_date_last = $20, close_date_slip_days = $21,
       status_changed_at = CASE WHEN status IS DISTINCT FROM $9 THEN coalesce($22::timestamptz, now()) ELSE status_changed_at END
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &params,
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpportunityState {
    pub typed: Typed,
    pub shared: SharedState,
    pub version: i64,
}

pub fn opportunity_snapshot(typed: &Typed, shared: &SharedState) -> JsonObject {
    let mut out = json_object(&typed.to_json());
    for (k, v) in json_object(&state_of(shared).to_json()) {
        out.insert(k, v);
    }
    row_snapshot("public.opportunities", &out)
}

pub fn log_opportunity(ctx: &Ctx, id: &str, before: Option<&OpportunityState>, after: &OpportunityState) {
    ctx.activity.change(madops_base::context::ChangeLine::new(
        KIND,
        id,
        before.map(|b| opportunity_snapshot(&b.typed, &b.shared)),
        Some(opportunity_snapshot(&after.typed, &after.shared)),
        before.map(|b| b.version),
        after.version,
    ));
}

pub fn empty_state() -> SharedState {
    SharedState { owner_id: None, follower_ids: Vec::new(), tag_ids: Vec::new(), fields: Map::new(), deleted_at: None }
}

const HIDEABLE: [&str; 9] = ["value", "source", "expectedCloseDate", "closedOn", "statusChangedAt", "lostReason", "closeDateSlips", "closeDateSlipDays", "daysSinceStatusChange"];

pub fn opportunity_out(record: &RecordInfo, row: &OpportunityRow, defs: &[FieldDef], hidden: &BTreeSet<String>, tags: &HashMap<String, Value>, columns: &[String]) -> Value {
    let mut fields = values_by_key(defs, &record.fields, hidden);
    let t = &row.typed;
    if !columns.is_empty() {
        let mut standard = json_object(&t.to_json());
        standard.insert("statusChangedAt".into(), Value::String(row.status_changed_at.clone()));
        standard.insert("updatedAt".into(), Value::String(row.updated_at.clone()));
        standard.insert("forecastProbability".into(), row.forecast_probability.clone());
        standard.insert("daysSinceStageChange".into(), row.days_since_stage_change.clone());
        standard.insert("daysSinceStatusChange".into(), row.days_since_status_change.clone());
        standard.insert("daysSinceUpdate".into(), row.days_since_update.clone());
        standard.insert("value".into(), Value::from(t.amount_micros));
        standard.insert("ownerId".into(), json!(record.owner_id));
        standard.insert("followerIds".into(), json!(record.follower_ids));
        standard.insert("createdAt".into(), Value::String(record.created_at.clone()));
        for column in columns {
            if let Some(value) = standard.get(column) {
                if !fields.contains_key(column) {
                    fields.insert(column.clone(), value.clone());
                }
            }
        }
    }
    let tag_list: Vec<Value> = record.tag_ids.iter().filter_map(|id| tags.get(id).cloned()).collect();
    let mut out = json_object(&json!({
        "id": record.id,
        "version": record.version,
        "name": t.name,
        "pipelineId": t.pipeline_id,
        "stageId": t.stage_id,
        "stageEnteredAt": t.stage_entered_at,
        "stageHistory": t.stage_history,
        "status": t.status,
        "statusChangedAt": row.status_changed_at,
        "lostReason": t.lost_reason,
        "value": { "amountMicros": t.amount_micros, "currency": t.currency },
        "ownerId": record.owner_id,
        "followerIds": record.follower_ids,
        "contactId": t.contact_id,
        "companyId": t.company_id,
        "expectedCloseDate": t.expected_close_date,
        "closedOn": t.closed_on,
        "source": t.source,
        "probability": t.probability,
        "forecastProbability": row.forecast_probability,
        "closeDateSlips": t.close_date_slips,
        "closeDateSlipDays": t.close_date_slip_days,
        "daysSinceStageChange": row.days_since_stage_change,
        "daysSinceStatusChange": row.days_since_status_change,
        "daysSinceUpdate": row.days_since_update,
        "tags": tag_list,
        "fields": Value::Object(fields),
        "createdAt": record.created_at,
        "updatedAt": row.updated_at,
        "deletedAt": record.deleted_at,
    }));
    for key in HIDEABLE {
        if hidden.contains(key) {
            out.remove(key);
        }
    }
    Value::Object(out)
}

pub enum Source<'a> {
    Ids(&'a [String]),
    Loaded(RecordInfo, OpportunityRow),
}

pub async fn read_opportunities(db: &Db, place: &Place, source: Source<'_>, visibility: &RecordVisibility, columns: &[String], fields: Option<&[FieldDef]>) -> Result<Vec<Value>, Error> {
    let read = match source {
        Source::Ids(ids) => OPPORTUNITY_TABLE.read(db, place, ids).await?,
        Source::Loaded(record, row) => {
            let id = row.id.clone();
            OPPORTUNITY_TABLE.read_loaded(record, &id, row)?
        }
    };
    if read.ids.is_empty() {
        return Ok(Vec::new());
    }
    let defs: Vec<FieldDef> = match fields {
        Some(defs) => defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect(),
        None => load_fields(db, place, Some(KIND), LoadFields::default()).await?,
    };
    let hidden = hidden_keys(&defs, visibility);
    let mut tag_ids: Vec<String> = Vec::new();
    for record in read.records.values() {
        for id in &record.tag_ids {
            if !tag_ids.contains(id) {
                tag_ids.push(id.clone());
            }
        }
    }
    let tags: HashMap<String, Value> = tags_by_ids(db, place, &tag_ids, false).await?.iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id.clone(), tag_out(t))).collect();
    let mut out = Vec::new();
    for id in &read.ids {
        if let (Some(record), Some(row)) = (read.records.get(id), read.rows.get(id)) {
            if record.kind == KIND {
                out.push(opportunity_out(record, row, &defs, &hidden, &tags, columns));
            }
        }
    }
    Ok(out)
}

pub async fn read_opportunity(db: &Db, place: &Place, source: Source<'_>, visibility: &RecordVisibility) -> Result<Value, Error> {
    let id = match &source {
        Source::Ids(ids) => ids.first().cloned().unwrap_or_default(),
        Source::Loaded(record, _) => record.id.clone(),
    };
    read_opportunities(db, place, source, visibility, &[], None).await?.into_iter().next().ok_or_else(|| Error::other(format!("the Opportunity {id} has no row")))
}

fn group_thousands(digits: &str) -> String {
    let mut out = String::new();
    let len = digits.len();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn money_text(amount_micros: i64, currency: &str) -> String {
    let digits = format!("{:07}", amount_micros.unsigned_abs());
    let (whole, tail) = digits.split_at(digits.len() - 6);
    let mut fraction = tail.trim_end_matches('0').to_owned();
    while fraction.len() < 2 {
        fraction.push('0');
    }
    let sign = if amount_micros < 0 { "-" } else { "" };
    format!("{sign}{}.{fraction} {currency}", group_thousands(whole))
}

pub fn describe_typed(t: &Typed) -> String {
    let mut parts = vec![format!("\"{}\"", t.name), format!("worth {}", money_text(t.amount_micros, &t.currency)), format!("status {}", t.status)];
    if let Some(date) = t.expected_close_date.as_deref().filter(|d| !d.is_empty()) {
        parts.push(format!("expected to close {date}"));
    }
    parts.join(", ")
}

pub async fn visible_opportunity(ctx: &Ctx, place: &Place, id: &str, lock: bool, trash: bool) -> Result<(RecordInfo, OpportunityRow), Error> {
    let db = madops_base::record::db_of(ctx)?;
    let ids = [id.to_owned()];
    let loaded = if lock { None } else { Some(OPPORTUNITY_TABLE.read(db, place, &ids).await?) };
    let record = match &loaded {
        Some(loaded) => loaded.records.get(id).cloned(),
        None => find_records(db, place, &ids, true).await?.get(id).cloned(),
    };
    let Some(record) = record else { return Err(not_found().into()) };
    if record.kind != KIND || !can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) || (record.deleted_at.is_some() && !trash) {
        return Err(not_found().into());
    }
    let row = match loaded {
        Some(loaded) => loaded.rows.get(id).cloned(),
        None => load_rows(db, place, &ids, true).await?.remove(id),
    };
    let Some(row) = row else { return Err(not_found().into()) };
    let viewer = ctx.visibility.viewer_id.as_deref();
    if record.owner_id.is_none() || record.owner_id.as_deref() != viewer {
        let p = load_pipeline(db, place, &row.typed.pipeline_id, false).await?;
        let seen = match &p {
            Some(p) => sees_pipeline(p, &ctx.visibility, admin_here(ctx, place).await?),
            None => false,
        };
        if !seen {
            return Err(not_found().into());
        }
    }
    Ok((record, row))
}

pub fn pipeline_limit(seen: &RecordVisibility, place: &Place) -> Where {
    let (place, viewer_id, then) = (place.clone(), seen.viewer_id.clone(), seen.published.clone());
    Arc::new(move |param: &mut dyn FnMut(Value) -> String| {
        let viewer = param(viewer_id.clone().map_or(Value::Null, Value::String));
        let sub = param(Value::String(place.sub_account_id.clone()));
        let account = param(Value::String(place.account_id.clone()));
        let since = then.as_ref().map_or(String::new(), |then| {
            let (at, hidden) = (param(json!(then.at.to_string())), param(json!(then.hidden)));
            format!(" AND (p.created_at >= to_timestamp({at}::text::bigint / 1000.0) OR p.id = ANY ({hidden}::uuid[]))")
        });
        format!(
            "(r.id NOT IN (SELECT o.id FROM opportunities o JOIN pipelines p ON p.sub_account_id = o.sub_account_id AND p.account_id = o.account_id AND p.id = o.pipeline_id
                WHERE o.sub_account_id = {sub}::uuid AND o.account_id = {account}::uuid
                  AND p.visible_to IS NOT NULL AND NOT coalesce({viewer}::uuid = ANY (p.visible_to), false){since})
            OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id
                  AND s.owner_id = {viewer}::uuid))"
        )
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub id: String,
    pub name: String,
}

pub async fn open_for(db: &Db, place: &Place, contact_ids: &[String], pipeline_id: &str, except: Option<&str>) -> Result<Vec<Named>, Error> {
    let found = rows(
        db,
        "SELECT o.id, o.name FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
     WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = ANY ($3::uuid[]) AND o.pipeline_id = $4 AND o.status = 'open' AND r.deleted_at IS NULL
       AND ($5::uuid IS NULL OR o.id <> $5) ORDER BY r.created_at, o.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(contact_ids), text(pipeline_id), Param::from(except)],
    )
    .await?;
    Ok(found.iter().map(|r| Named { id: r.string("id"), name: r.string("name") }).collect())
}

pub async fn named_for(db: &Db, place: &Place, contact_id: &str, pipeline_id: &str, name: &str, status: &str) -> Result<Vec<(String, String)>, Error> {
    let found = rows(
        db,
        "SELECT o.id, o.status FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
     WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $3 AND o.pipeline_id = $4 AND lower(o.name) = lower($5) AND r.deleted_at IS NULL
     ORDER BY (o.status = $6) DESC, (o.status = 'open') DESC, r.created_at DESC, o.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(pipeline_id), text(name), text(status)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("id"), r.string("status"))).collect())
}

pub async fn lock_contacts_open(db: &Db, place: &Place, contact_ids: &[Option<String>]) -> Result<(), Error> {
    let mut ids: Vec<String> = Vec::new();
    for id in contact_ids.iter().flatten() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    for id in ids {
        rows(db, "SELECT pg_advisory_xact_lock(hashtextextended('opportunities.open:' || $1 || ':' || $2, 0))", &[text(&place.sub_account_id), text(&id)]).await?;
    }
    Ok(())
}

pub async fn open_in_turn(db: &Db, place: &Place, contact_id: &str, pipeline_id: &str) -> Result<Vec<Named>, Error> {
    let contacts = [contact_id.to_owned()];
    let likely = open_for(db, place, &contacts, pipeline_id, None).await?;
    lock_records(db, place, &likely.iter().map(|o| o.id.clone()).collect::<Vec<_>>()).await?;
    lock_contacts_open(db, place, &[Some(contact_id.to_owned())]).await?;
    open_for(db, place, &contacts, pipeline_id, None).await
}

pub async fn open_in_all(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    let sql = "SELECT o.id FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id
     WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = $3 AND o.status = 'open' AND r.deleted_at IS NULL ORDER BY o.id LIMIT 2";
    let args = [text(&place.sub_account_id), text(&place.account_id), text(contact_id)];
    let likely: Vec<String> = rows(db, sql, &args).await?.iter().map(|r| r.string("id")).collect();
    lock_records(db, place, &likely).await?;
    lock_contacts_open(db, place, &[Some(contact_id.to_owned())]).await?;
    Ok(rows(db, sql, &args).await?.iter().map(|r| r.string("id")).collect())
}

pub async fn sees(ctx: Ctx, place: Place, records: Vec<RecordInfo>) -> Result<HashSet<String>, Error> {
    let shown: Vec<&RecordInfo> = records.iter().filter(|r| can_see(&ctx, Some(&r.id), r.owner_id.as_deref(), &r.follower_ids)).collect();
    let viewer = ctx.visibility.viewer_id.clone();
    let mut out: HashSet<String> = shown.iter().map(|r| r.id.clone()).collect();
    let unowned: Vec<&&RecordInfo> = shown.iter().filter(|r| r.owner_id.is_none() || r.owner_id != viewer).collect();
    if unowned.is_empty() {
        return Ok(out);
    }
    let db = madops_base::record::db_of(&ctx)?;
    let typed = load_rows(db, &place, &unowned.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), false).await?;
    let mut pipeline_ids: Vec<String> = Vec::new();
    for t in typed.values() {
        if !pipeline_ids.contains(&t.typed.pipeline_id) {
            pipeline_ids.push(t.typed.pipeline_id.clone());
        }
    }
    let pipelines: HashMap<String, PipelineRow> = load_pipelines(db, &place, Some(&pipeline_ids), false).await?.into_iter().map(|p| (p.id.clone(), p)).collect();
    if pipelines.values().all(|p| p.state.visible_to.is_none()) {
        return Ok(out);
    }
    let admin = admin_here(&ctx, &place).await?;
    for r in unowned {
        let p = typed.get(&r.id).and_then(|t| pipelines.get(&t.typed.pipeline_id));
        if !p.is_some_and(|p| sees_pipeline(p, &ctx.visibility, admin)) {
            out.remove(&r.id);
        }
    }
    Ok(out)
}

pub async fn trash_followers(db: Db, place: Place, moved: Vec<TrashMove>) -> Result<Vec<TrashFollower>, Error> {
    let holders: Vec<&TrashMove> = moved.iter().filter(|m| m.kind == "contact" || m.kind == "company").collect();
    let mut out: Vec<TrashFollower> = Vec::new();
    let trashed: Vec<&&TrashMove> = holders.iter().filter(|m| m.was.is_none() && m.deleted_at.is_some()).collect();
    if !trashed.is_empty() {
        let mut at: Vec<(String, Option<String>)> = Vec::new();
        for m in &trashed {
            if let Some(slot) = at.iter_mut().find(|(id, _)| *id == m.id) {
                slot.1 = m.deleted_at.clone();
            } else {
                at.push((m.id.clone(), m.deleted_at.clone()));
            }
        }
        let keys: Vec<String> = at.iter().map(|(id, _)| id.clone()).collect();
        let theirs = rows(
            &db,
            "SELECT id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND (contact_id = ANY ($3::uuid[]) OR company_id = ANY ($3::uuid[])) ORDER BY id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&keys)],
        )
        .await?;
        lock_records(&db, &place, &theirs.iter().map(|r| r.string("id")).collect::<Vec<_>>()).await?;
        let taken = rows(
            &db,
            "UPDATE opportunities o SET trashed_with = CASE WHEN o.contact_id = ANY ($3::uuid[]) THEN o.contact_id ELSE o.company_id END
         WHERE o.sub_account_id = $1 AND o.account_id = $2 AND (o.contact_id = ANY ($3::uuid[]) OR o.company_id = ANY ($3::uuid[]))
           AND (SELECT r.deleted_at IS NULL FROM records r WHERE r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id)
         RETURNING o.id, o.trashed_with",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&keys)],
        )
        .await?;
        for t in taken {
            let with = t.string("trashed_with");
            out.push(TrashFollower { id: t.string("id"), deleted_at: at.iter().find(|(id, _)| *id == with).and_then(|(_, d)| d.clone()) });
        }
    }
    let back: Vec<String> = holders.iter().filter(|m| m.was.is_some() && m.deleted_at.is_none()).map(|m| m.id.clone()).collect();
    if !back.is_empty() {
        let waiting = rows(
            &db,
            "SELECT id, pipeline_id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND trashed_with = ANY ($3::uuid[]) ORDER BY id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&back)],
        )
        .await?;
        hold_pipelines(&db, &place, &waiting.iter().map(|o| o.string("pipeline_id")).collect::<Vec<_>>()).await?;
        lock_records(&db, &place, &waiting.iter().map(|o| o.string("id")).collect::<Vec<_>>()).await?;
        let restored = rows(
            &db,
            "UPDATE opportunities SET trashed_with = NULL WHERE sub_account_id = $1 AND account_id = $2 AND trashed_with = ANY ($3::uuid[])
         RETURNING id, contact_id, pipeline_id, stage_id, status",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&back)],
        )
        .await?;
        let mut pipeline_ids: Vec<String> = Vec::new();
        for r in &restored {
            let p = r.string("pipeline_id");
            if !pipeline_ids.contains(&p) {
                pipeline_ids.push(p);
            }
        }
        let pipelines: HashMap<String, PipelineRow> = load_pipelines(&db, &place, Some(&pipeline_ids), false).await?.into_iter().map(|p| (p.id.clone(), p)).collect();
        let several_open = settings_of(&db, &place).await?.several_open;
        let opening: Vec<Option<String>> = restored.iter().filter(|r| r.string("status") == "open" && r.str("contact_id").is_some()).map(|r| r.str("contact_id")).collect();
        if !several_open && !opening.is_empty() {
            lock_contacts_open(&db, &place, &opening).await?;
        }
        let mut taken: HashSet<String> = HashSet::new();
        for r in &restored {
            let id = r.string("id");
            let pipeline_id = r.string("pipeline_id");
            let stage_id = r.string("stage_id");
            let status = r.string("status");
            let Some(p) = pipelines.get(&pipeline_id) else { continue };
            if p.state.deleted_at.is_some() || !p.state.stages.iter().any(|st| st.id == stage_id) {
                continue;
            }
            if let (false, true, Some(contact_id)) = (several_open, status == "open", r.str("contact_id")) {
                let key = format!("{contact_id}:{pipeline_id}");
                if taken.contains(&key) || !open_for(&db, &place, &[contact_id], &pipeline_id, Some(&id)).await?.is_empty() {
                    continue;
                }
                taken.insert(key);
            }
            out.push(TrashFollower { id, deleted_at: None });
        }
    }
    Ok(out)
}

pub async fn owner_partners(db: Db, place: Place, ids: Vec<String>) -> Result<Vec<String>, Error> {
    let s = owners_of_settings(load_settings(&db, &place, false).await?.as_ref());
    let in_step = !s.allow_different_owners;
    let mut out: Vec<String> = Vec::new();
    if in_step || s.owner_follows_contact {
        let found = rows(
            &db,
            "SELECT contact_id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND contact_id IS NOT NULL",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
        out.extend(found.iter().map(|r| r.string("contact_id")));
    }
    if in_step || s.contact_owner_follows {
        let found = rows(
            &db,
            "SELECT id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
        out.extend(found.iter().map(|r| r.string("id")));
    }
    Ok(out)
}

pub async fn follow_ons_of(db: Db, place: Place, ids: Vec<String>) -> Result<Vec<String>, Error> {
    let found = rows(
        &db,
        "SELECT DISTINCT contact_id FROM opportunities WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND contact_id IS NOT NULL",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("contact_id")).collect())
}

pub async fn owner_follow_ons(db: Db, place: Place, changes: Vec<OwnerChange>) -> Result<Vec<OwnerFollowOn>, Error> {
    let mut opportunities: Vec<&OwnerChange> = changes.iter().filter(|c| c.kind == KIND).collect();
    opportunities.sort_by(|a, b| if a.id < b.id { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater });
    let contacts: Vec<&OwnerChange> = changes.iter().filter(|c| c.kind == "contact").collect();
    if opportunities.is_empty() && contacts.is_empty() {
        return Ok(Vec::new());
    }
    let s = owners_of_settings(load_settings(&db, &place, false).await?.as_ref());
    let in_step = !s.allow_different_owners;
    if !in_step && !s.owner_follows_contact && !s.contact_owner_follows {
        return Ok(Vec::new());
    }
    let asked: HashSet<&str> = changes.iter().map(|c| c.id.as_str()).collect();
    let mut out: Vec<OwnerFollowOn> = Vec::new();
    if !opportunities.is_empty() && (in_step || s.owner_follows_contact) {
        let found = rows(
            &db,
            "SELECT o.id, o.contact_id FROM opportunities o
       CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.contact_id AND r.deleted_at IS NULL OFFSET 0) c
       WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&opportunities.iter().map(|c| c.id.clone()).collect::<Vec<_>>())],
        )
        .await?;
        let contact_of: HashMap<String, String> = found.iter().map(|r| (r.string("id"), r.string("contact_id"))).collect();
        for change in &opportunities {
            let Some(contact_id) = contact_of.get(&change.id) else { continue };
            if asked.contains(contact_id.as_str()) {
                continue;
            }
            out.push(OwnerFollowOn {
                id: contact_id.clone(),
                owner_id: if in_step { Some(change.owner_id.clone()) } else { None },
                add_followers: match (&change.owner_id, s.owner_follows_contact) {
                    (Some(owner), true) => vec![owner.clone()],
                    _ => Vec::new(),
                },
            });
        }
    }
    if !contacts.is_empty() && (in_step || s.contact_owner_follows) {
        let mut owner_of: Vec<(String, Option<String>)> = Vec::new();
        for c in &contacts {
            if let Some(slot) = owner_of.iter_mut().find(|(id, _)| *id == c.id) {
                slot.1 = c.owner_id.clone();
            } else {
                owner_of.push((c.id.clone(), c.owner_id.clone()));
            }
        }
        let found = rows(
            &db,
            "SELECT o.id, o.contact_id, o.status FROM opportunities o
       JOIN records r ON r.sub_account_id = o.sub_account_id AND r.account_id = o.account_id AND r.id = o.id AND r.deleted_at IS NULL
       WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.contact_id = ANY ($3::uuid[])
       ORDER BY o.id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&owner_of.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>())],
        )
        .await?;
        for o in found {
            let contact_id = o.string("contact_id");
            let Some((_, owner_id)) = owner_of.iter().find(|(id, _)| *id == contact_id) else { continue };
            let id = o.string("id");
            if asked.contains(id.as_str()) {
                continue;
            }
            out.push(OwnerFollowOn {
                id,
                owner_id: if in_step && o.string("status") == "open" { Some(owner_id.clone()) } else { None },
                add_followers: match (owner_id, s.contact_owner_follows) {
                    (Some(owner), true) => vec![owner.clone()],
                    _ => Vec::new(),
                },
            });
        }
    }
    Ok(out)
}

pub fn fixed_defs(defs: Vec<FieldDef>) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync {
    move |_kind: String| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) }) as BoxFuture<Result<Vec<FieldDef>, Error>>
    }
}

pub fn defs_of(db: &Db, place: &Place) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync + use<> {
    let db = db.clone();
    let place = place.clone();
    move |kind: String| {
        let db = db.clone();
        let place = place.clone();
        Box::pin(async move { load_fields(&db, &place, Some(&kind), LoadFields::default()).await }) as BoxFuture<Result<Vec<FieldDef>, Error>>
    }
}

async fn put_shared(db: &Db, place: &Place, record: &RecordInfo, next: SharedState) -> Result<i64, Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let defs_of = fixed_defs(defs);
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next }], &defs_of, SaveOptions { follow: Some(false), owners: None }).await?;
    if let Some(line) = lines.first() {
        return Ok(line.version_after);
    }
    Ok(bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1))
}

fn is_snapshot(value: &Value) -> bool {
    value.get("pipelineId").is_some_and(Value::is_string) && value.get("stageId").is_some_and(Value::is_string)
}

pub struct OpportunityUndo;

#[async_trait]
impl RecordUndoTarget for OpportunityUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()]).await?.get(record_id).copied())
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(record) = find_records(db, place, &[record_id.to_owned()], true).await?.get(record_id).cloned() else {
            return Err(Error::other(format!("the Opportunity {record_id} is gone")));
        };
        if state.is_null() {
            let deleted_at = match &record.deleted_at {
                Some(at) => at.clone(),
                None => iso_ms(database_now(db).await?),
            };
            let next = SharedState { deleted_at: Some(deleted_at), ..state_of(&record.shared()) };
            return Ok(Restored { version: put_shared(db, place, &record, next).await?, ..Restored::default() });
        }
        if !is_snapshot(state) {
            return Err(Error::other(format!("an opportunity line of {record_id} holds no Opportunity")));
        }
        let days = match state.get("closeDateSlipDays") {
            Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
            _ => load_rows(db, place, &[record_id.to_owned()], false).await?.get(record_id).map_or(0, |r| r.typed.close_date_slip_days),
        };
        let typed = Typed { close_date_slip_days: days, ..Typed::from_snapshot(state) };
        write_typed(db, place, record_id, &typed, None).await?;
        let shared = SharedState {
            owner_id: match state.get("ownerId") {
                None => record.owner_id.clone(),
                Some(v) => v.as_str().map(str::to_owned),
            },
            follower_ids: strings(state.get("followerIds").filter(|v| !v.is_null())).unwrap_or_else(|| record.follower_ids.clone()),
            tag_ids: strings(state.get("tagIds").filter(|v| !v.is_null())).unwrap_or_else(|| record.tag_ids.clone()),
            fields: match state.get("fields") {
                None | Some(Value::Null) => record.fields.clone(),
                Some(v) => json_object(v),
            },
            deleted_at: state.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
        };
        Ok(Restored { version: put_shared(db, place, &record, shared).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = load_rows(db, place, &[record_id.to_owned()], false).await?.remove(record_id);
        Ok(Some(match row {
            Some(row) => format!("it is now {}", describe_typed(&row.typed)),
            None => "it is gone".to_owned(),
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        crate::opportunity::after_opportunity_undo(ctx, place, items).await
    }
}

pub const SETTINGS_KIND: &str = "opportunity-settings";

#[derive(Clone, Debug, PartialEq)]
pub struct RiskThresholds {
    pub slips_high: i64,
    pub days_high: i64,
    pub slips_medium: i64,
    pub days_medium: i64,
}

pub const DEFAULT_RISK: RiskThresholds = RiskThresholds { slips_high: 2, days_high: 14, slips_medium: 1, days_medium: 7 };

impl RiskThresholds {
    pub fn to_json(&self) -> Value {
        json!({ "slipsHigh": self.slips_high, "daysHigh": self.days_high, "slipsMedium": self.slips_medium, "daysMedium": self.days_medium })
    }
}

fn safe_positive(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n > 0.0).then_some(n as i64)
}

pub fn risk_of(value: &Value) -> RiskThresholds {
    let v = if value.is_object() { value } else { &Value::Null };
    RiskThresholds {
        slips_high: safe_positive(v.get("slipsHigh")).unwrap_or(DEFAULT_RISK.slips_high),
        days_high: safe_positive(v.get("daysHigh")).unwrap_or(DEFAULT_RISK.days_high),
        slips_medium: safe_positive(v.get("slipsMedium")).unwrap_or(DEFAULT_RISK.slips_medium),
        days_medium: safe_positive(v.get("daysMedium")).unwrap_or(DEFAULT_RISK.days_medium),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnerSettings {
    pub allow_different_owners: bool,
    pub owner_follows_contact: bool,
    pub contact_owner_follows: bool,
}

pub const DEFAULT_OWNERS: OwnerSettings = OwnerSettings { allow_different_owners: true, owner_follows_contact: false, contact_owner_follows: false };

pub fn owners_of(value: &Value) -> OwnerSettings {
    let pick = |key: &str, default: bool| value.get(key).and_then(Value::as_bool).unwrap_or(default);
    OwnerSettings {
        allow_different_owners: pick("allowDifferentOwners", DEFAULT_OWNERS.allow_different_owners),
        owner_follows_contact: pick("ownerFollowsContact", DEFAULT_OWNERS.owner_follows_contact),
        contact_owner_follows: pick("contactOwnerFollows", DEFAULT_OWNERS.contact_owner_follows),
    }
}

fn owners_of_settings(settings: Option<&Settings>) -> OwnerSettings {
    settings.map_or(DEFAULT_OWNERS, |s| s.owners)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub id: String,
    pub several_open: bool,
    pub lost_reasons: Vec<String>,
    pub currency: String,
    pub at_risk: RiskThresholds,
    pub owners: OwnerSettings,
    pub version: i64,
}

pub async fn load_settings(db: &Db, place: &Place, lock: bool) -> Result<Option<Settings>, Error> {
    let sql = format!(
        "SELECT id, several_open, lost_reasons, currency, at_risk, allow_different_owners, owner_follows_contact, contact_owner_follows, version
     FROM opportunity_settings WHERE sub_account_id = $1 AND account_id = $2 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let row = one(db, &sql, &place_params(place)).await?;
    Ok(row.map(|row| Settings {
        id: row.string("id"),
        several_open: row.bool("several_open").unwrap_or(false),
        lost_reasons: strings(Some(&row.value("lost_reasons"))).unwrap_or_default(),
        currency: row.string("currency"),
        at_risk: risk_of(&row.value("at_risk")),
        owners: OwnerSettings {
            allow_different_owners: row.bool("allow_different_owners").unwrap_or(true),
            owner_follows_contact: row.bool("owner_follows_contact").unwrap_or(false),
            contact_owner_follows: row.bool("contact_owner_follows").unwrap_or(false),
        },
        version: row.i64("version").unwrap_or(0),
    }))
}

pub fn default_settings() -> Value {
    json!({
        "severalOpen": false,
        "lostReasons": ["Price", "Timing"],
        "currency": "USD",
        "atRisk": DEFAULT_RISK.to_json(),
        "allowDifferentOwners": DEFAULT_OWNERS.allow_different_owners,
        "ownerFollowsContact": DEFAULT_OWNERS.owner_follows_contact,
        "contactOwnerFollows": DEFAULT_OWNERS.contact_owner_follows,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsNow {
    pub several_open: bool,
    pub lost_reasons: Vec<String>,
    pub currency: String,
    pub at_risk: RiskThresholds,
    pub owners: OwnerSettings,
}

pub async fn settings_of(db: &Db, place: &Place) -> Result<SettingsNow, Error> {
    let s = load_settings(db, place, false).await?;
    let currency = match place_currency_set(db, place).await? {
        Some(c) => c,
        None => s.as_ref().map_or_else(|| "USD".to_owned(), |s| s.currency.clone()),
    };
    Ok(match s {
        Some(s) => SettingsNow { several_open: s.several_open, lost_reasons: s.lost_reasons, currency, at_risk: s.at_risk, owners: s.owners },
        None => SettingsNow { several_open: false, lost_reasons: vec!["Price".into(), "Timing".into()], currency, at_risk: DEFAULT_RISK, owners: DEFAULT_OWNERS },
    })
}

pub struct SettingsUndo;

#[async_trait]
impl RecordUndoTarget for SettingsUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some((MODULE.to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_settings(db, place, true).await?.map(|s| s.version))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let defaults = default_settings();
        let s = if state.is_null() { &defaults } else { state };
        let owners = owners_of(s);
        let risk = risk_of(s.get("atRisk").unwrap_or(&Value::Null));
        let row = one(
            db,
            "UPDATE opportunity_settings SET several_open = $3, lost_reasons = $4, currency = $5, at_risk = $6,
         allow_different_owners = $7, owner_follows_contact = $8, contact_owner_follows = $9, version = version + 1
       WHERE sub_account_id = $1 AND account_id = $2 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                Param::from(s.get("severalOpen")),
                Param::from(s.get("lostReasons")),
                Param::from(s.get("currency")),
                Param::json(&risk.to_json()),
                Param::from(owners.allow_different_owners),
                Param::from(owners.owner_follows_contact),
                Param::from(owners.contact_owner_follows),
            ],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

pub const CARDS_KIND: &str = "opportunity-cards";

pub struct CardsUndo;

#[async_trait]
impl RecordUndoTarget for CardsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version FROM opportunity_cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            &[text(&place.sub_account_id), text(&place.account_id), text(record_id)],
        )
        .await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let fields = strings(state.get("fields").filter(|v| !v.is_null())).unwrap_or_default();
        let row = one(
            db,
            "UPDATE opportunity_cards SET fields = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(record_id), Param::array(&fields)],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}
