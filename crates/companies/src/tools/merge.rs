// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{
    AttachmentsOptions, EXAMPLE_ID, FieldDef, ID, LoadFields, LoadedRecord, Place, RecordMerge, RecordUndoTarget, Restored, SaveOptions, SharedState, StateChange, VisibleOptions,
    assignment_visibility, attached_across, attachments_of, bump_versions, db_of, derived_id, doubles_of, follow_merge, hidden_keys, invalid, json_object, json_param, load_fields,
    lock_owner_change, move_attachments, move_folders_and_conversations, not_found, one, place_of, record_tool, rows, save_states, state_of, tags_by_ids, text,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Exposure, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema, number_value};
use serde_json::{Map, Value, json};

use crate::call::call_or_fail;
use crate::company::{refuse_domain_clash, visible_company};
use crate::schemas::{COMPANY, COMPANY_PAIR};
use crate::store::{CompanyRow, CompanyState, KIND, Source, Typed, defs_of, hidden_own, log_company, read_company, without_hidden, write_typed};
use crate::tools::core::replay;
use crate::values::WEBMAIL;

pub const PAIR_KIND: &str = "company-duplicate-pair";

fn pair_id(place: &Place, a: &str, b: &str) -> String {
    let (first, second) = if js::cmp16(a, b).is_lt() { (a, b) } else { (b, a) };
    derived_id(&["company-duplicate-pair", &place.account_id, &place.sub_account_id, first, second])
}

struct Candidate {
    first: String,
    second: String,
    reasons: Vec<Value>,
    newest: i64,
}

const CANDIDATES: &str = r"WITH live AS (
       SELECT c.id, r.created_at, c.phone, nullif(split_part(c.email, '@', 2), '') AS email_domain,
              coalesce(nullif(btrim(regexp_replace(regexp_replace(lower(normalize(c.name, NFKC)), '[\x01-\x2f\x3a-\x40\x5b-\x60\x7b-\x7f]+', ' ', 'g'),
                '\s(ltd|limited|inc|incorporated|llc|gmbh|sa|sas|sarl|corp|corporation|co|company|plc|bv|ag)\s*$', '')), ''), lower(btrim(normalize(c.name, NFKC)))) AS name_key
       FROM companies c CROSS JOIN LATERAL (
         SELECT r.created_at FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = c.id AND r.kind = 'company' AND r.deleted_at IS NULL OFFSET 0
       ) r
       WHERE c.sub_account_id = $1 AND c.account_id = $2
     ), sets AS (
       SELECT k.field, k.value, array_agg(l.id ORDER BY l.id) AS ids, array_agg(l.created_at ORDER BY l.id) AS made
       FROM live l, LATERAL (VALUES ('phone', l.phone), ('email-domain', CASE WHEN NOT (l.email_domain = ANY ($3::text[])) THEN l.email_domain END), ('name', nullif(l.name_key, ''))) k(field, value)
       WHERE k.value IS NOT NULL
       GROUP BY k.field, k.value HAVING count(*) > 1
     ), pairs AS (
       SELECT a.id AS first, b.id AS second, json_agg(json_build_object('field', s.field, 'value', s.value) ORDER BY s.field) AS reasons, max(greatest(a.at, b.at)) AS newest
       FROM sets s, unnest(s.ids, s.made) WITH ORDINALITY a(id, at, n), unnest(s.ids[a.n + 1:], s.made[a.n + 1:]) b(id, at)
       GROUP BY 1, 2
     )
     SELECT first, second, reasons, newest FROM pairs
     WHERE (first, second) NOT IN (SELECT first_id, second_id FROM company_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL)
     ORDER BY newest DESC
     LIMIT 2000";

async fn candidates(db: &Db, place: &Place) -> Result<Vec<Candidate>, Error> {
    let found = rows(db, CANDIDATES, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&WEBMAIL)]).await?;
    Ok(found
        .iter()
        .map(|r| Candidate {
            first: r.string("first"),
            second: r.string("second"),
            reasons: r.value("reasons").as_array().cloned().unwrap_or_default(),
            newest: r.ms("newest").unwrap_or(0),
        })
        .collect())
}

fn weight(field: &str) -> f64 {
    match field {
        "phone" => 0.5,
        "email-domain" => 0.3,
        "name" => 0.4,
        _ => 0.0,
    }
}

struct Pair {
    id: String,
    first: String,
    second: String,
    reasons: Vec<Value>,
    score: f64,
}

impl Pair {
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "companyIds": [self.first, self.second], "reasons": self.reasons, "score": number_value(self.score) })
    }
}

async fn visible_pairs(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<Pair>, Error> {
    let found = candidates(db, place).await?;
    let ids: Vec<String> = found.iter().flat_map(|c| [c.first.clone(), c.second.clone()]).collect();
    let seen = assignment_visibility(ctx, db, place, &ids).await?;
    let unseen = hidden_own(&ctx.visibility.hidden_fields.iter().cloned().collect());
    let shown = |r: &Value| {
        let field = r.get("field").and_then(Value::as_str).unwrap_or("");
        !unseen.contains(if field == "email-domain" { "email" } else { field })
    };
    let mut pairs: Vec<(Pair, i64)> = found
        .into_iter()
        .filter(|c| seen.get(&c.first) == Some(&true) && seen.get(&c.second) == Some(&true))
        .map(|c| {
            let sum = c.reasons.iter().fold(0.0, |s, r| s + weight(r.get("field").and_then(Value::as_str).unwrap_or("")));
            let score = f64::min(1.0, (sum * 100.0 + 0.5).floor() / 100.0);
            let reasons: Vec<Value> = c.reasons.iter().filter(|r| shown(r)).cloned().collect();
            (Pair { id: pair_id(place, &c.first, &c.second), first: c.first, second: c.second, reasons, score }, c.newest)
        })
        .collect();
    pairs.sort_by(|(a, an), (b, bn)| {
        let by_score = b.score - a.score;
        if by_score != 0.0 { by_score.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal) } else { (bn - an).cmp(&0) }
    });
    Ok(pairs.into_iter().map(|(p, _)| p).collect())
}

struct Dismissal {
    version: i64,
}

async fn dismissal_version(db: &Db, place: &Place, id: &str) -> Result<Option<Dismissal>, Error> {
    let row = one(
        db,
        "SELECT version, deleted_at FROM company_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.map(|r| Dismissal { version: r.i64("version").unwrap_or(0) }))
}

async fn set_dismissed(db: &Db, place: &Place, id: &str, dismissed: bool) -> Result<i64, Error> {
    let row = one(
        db,
        &format!(
            "UPDATE company_duplicate_dismissals SET deleted_at = {}, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            if dismissed { "NULL" } else { "now()" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct PairUndo;

#[async_trait]
impl RecordUndoTarget for PairUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(dismissal_version(db, place, record_id).await?.map(|d| d.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let dismissed = state.get("dismissed") == Some(&Value::Bool(true));
        Ok(Restored { version: set_dismissed(db, place, record_id, dismissed).await?, also_changed: None, put: None })
    }
}

const STANDARD: [&str; 7] = ["name", "domain", "phone", "email", "city", "address", "taxNumber"];

fn empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

struct Merged {
    typed: Typed,
    shared: SharedState,
}

const LOGGED: AttachmentsOptions = AttachmentsOptions { trashed_notes: true, folders_and_conversations: true };

fn picked<'a>(pick: &Map<String, Value>, key: &str, mine: Option<&'a Value>, theirs: Option<&'a Value>) -> Option<&'a Value> {
    if pick.get(key).and_then(Value::as_str) == Some("merge") {
        if empty(theirs) { mine } else { theirs }
    } else if empty(mine) {
        theirs
    } else {
        mine
    }
}

fn sorted_union(a: &[String], b: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in a.iter().chain(b.iter()) {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out.sort_by(|x, y| js::cmp16(x, y));
    out
}

fn merge_values(keep: &LoadedRecord<CompanyRow>, other: &LoadedRecord<CompanyRow>, pick: &Map<String, Value>, defs: &[FieldDef]) -> Merged {
    let k = &keep.row.typed;
    let o = &other.row.typed;
    let mut typed = k.clone();
    for field in STANDARD {
        let mine = k.standard(field);
        let theirs = o.standard(field);
        let value = picked(pick, field, Some(&mine), Some(&theirs)).cloned().unwrap_or(Value::Null);
        typed.set_standard(field, &value);
    }
    let mut fields: JsonObject = keep.record.fields.clone();
    for def in defs {
        if def.type_ == "calculated" {
            continue;
        }
        let mine = keep.record.fields.get(&def.id);
        let theirs = other.record.fields.get(&def.id);
        let value = picked(pick, &def.key, mine, theirs).cloned();
        if empty(value.as_ref()) {
            fields.shift_remove(&def.id);
        } else if let Some(value) = value {
            fields.insert(def.id.clone(), value);
        }
    }
    let shared = SharedState {
        owner_id: keep.record.owner_id.clone().or_else(|| other.record.owner_id.clone()),
        follower_ids: sorted_union(&keep.record.follower_ids, &other.record.follower_ids),
        tag_ids: sorted_union(&keep.record.tag_ids, &other.record.tag_ids),
        fields,
        deleted_at: None,
    };
    Merged { typed, shared }
}

fn values_out(merged: &Merged, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Value {
    let mut out = without_hidden(json_object(&merged.typed.to_json()), hidden);
    out.insert("ownerId".into(), json!(merged.shared.owner_id));
    out.insert("followerIds".into(), json!(merged.shared.follower_ids));
    out.shift_remove("autoCreated");
    for def in defs {
        if !hidden.contains(&def.key) && def.deleted_at.is_none() {
            out.insert(def.key.clone(), merged.shared.fields.get(&def.id).cloned().unwrap_or(Value::Null));
        }
    }
    Value::Object(out)
}

async fn opportunities_of(ctx: &Ctx, company_id: &str) -> Result<Vec<String>, Error> {
    let found = call_or_fail(ctx, "opportunities.list", json!({ "filter": { "field": "companyId", "op": "is", "value": company_id }, "limit": 500 }), &["unknown_tool"], None).await?;
    Ok(found
        .as_ref()
        .and_then(|f| f.get("opportunities"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().filter_map(|o| o.get("id").and_then(Value::as_str)).map(str::to_owned).collect()))
}

async fn move_counts(ctx: &Ctx, db: &Db, place: &Place, keep: &LoadedRecord<CompanyRow>, other: &LoadedRecord<CompanyRow>) -> Result<Value, Error> {
    let mine = attachments_of(db, place, &keep.record.id, AttachmentsOptions::default()).await?;
    let theirs = attachments_of(db, place, &other.record.id, AttachmentsOptions::default()).await?;
    let link_ids: HashSet<&str> = mine.links.iter().map(|l| l.id.as_str()).collect();
    let doubles: Vec<String> = doubles_of(db, place, &other.record.id, &keep.record.id).await?.iter().map(|d| d.string("behind")).collect();
    let params = [text(&place.sub_account_id), text(&place.account_id), text(&other.record.id)];
    let tasks = one(
        db,
        "SELECT count(*) AS n FROM record_links l
     CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = l.sub_account_id AND r.account_id = l.account_id AND r.id = CASE WHEN l.from_id = $3 THEN l.to_id ELSE l.from_id END AND r.kind = 'task' AND r.deleted_at IS NULL OFFSET 0) r
     WHERE l.sub_account_id = $1 AND l.account_id = $2 AND (l.from_id = $3 OR l.to_id = $3) AND l.deleted_at IS NULL AND NOT (l.id = ANY ($4::uuid[]))",
        &[&params[..], &[Param::array(&doubles)]].concat(),
    )
    .await?;
    let conversations = one(
        db,
        "SELECT count(*) AS n FROM conversation_links l WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_id = $3 AND l.deleted_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM conversation_links k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.record_id = $4 AND k.deleted_at IS NULL
         AND k.conversation_id = l.conversation_id AND k.message_ids IS NOT DISTINCT FROM l.message_ids)",
        &[&params[..], &[text(&keep.record.id)]].concat(),
    )
    .await?;
    let new_tags: Vec<String> = other.record.tag_ids.iter().filter(|t| !keep.record.tag_ids.contains(t)).cloned().collect();
    let tags = tags_by_ids(db, place, &new_tags, false).await?.iter().filter(|t| t.deleted_at.is_none()).count();
    let opportunities = opportunities_of(ctx, &other.record.id).await?.len();
    Ok(json!({
        "links": theirs.links.iter().filter(|l| !link_ids.contains(l.id.as_str()) && !doubles.contains(&l.id)).count(),
        "notes": theirs.notes.iter().filter(|n| !mine.notes.contains(n)).count(),
        "files": theirs.files.len(),
        "tags": tags,
        "tasks": tasks.and_then(|r| r.i64("n")).unwrap_or(0),
        "opportunities": opportunities,
        "conversations": conversations.and_then(|r| r.i64("n")).unwrap_or(0),
    }))
}

fn pick_input() -> Schema {
    json_param(z::record(z::string(), z::enumeration(&["keep", "merge"])))
        .default(json!({}))
        .describe("Per field (standard name or custom key), whose value to keep; the rest follow the kept Company, or the other's when the kept one is empty.")
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let pairs = visible_pairs(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    Ok(json!({ "pairs": pairs.iter().take(200).map(Pair::to_json).collect::<Vec<_>>() }))
}

async fn dismiss(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let pairs = visible_pairs(&ctx, db, &place).await?;
    let Some(pair) = pairs.iter().find(|p| p.id == id) else { return Err(not_found().into()) };
    let mut ids = [pair.first.clone(), pair.second.clone()];
    ids.sort_by(|a, b| js::cmp16(a, b));
    let [first, second] = ids;
    let principal = &ctx.tenant.principal;
    db.query(
        "INSERT INTO company_duplicate_dismissals (sub_account_id, account_id, id, first_id, second_id, dismissed_by_kind, dismissed_by_id, deleted_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, now()) ON CONFLICT DO NOTHING",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&pair.id),
            text(&first),
            text(&second),
            text(principal.kind.as_str()),
            text(&principal.id),
        ],
    )
    .await?;
    let before = dismissal_version(db, &place, &pair.id).await?;
    let version = set_dismissed(db, &place, &pair.id, true).await?;
    let snap = |dismissed: bool| json_object(&json!({ "companyIds": [first, second], "dismissed": dismissed }));
    ctx.activity.change(ChangeLine::new(
        PAIR_KIND,
        &pair.id,
        before.as_ref().filter(|b| b.version > 1).map(|_| snap(false)),
        Some(snap(true)),
        before.as_ref().map(|b| b.version),
        version,
    ));
    Ok(pair.to_json())
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let keep_id = input.get("keepId").and_then(Value::as_str).unwrap_or("");
    let merge_id = input.get("mergeId").and_then(Value::as_str).unwrap_or("");
    if keep_id == merge_id {
        return Err(invalid("mergeId", "A merge needs two different Companies; mergeId is the same Company as keepId.").into());
    }
    let keep = visible_company(&ctx, &place, keep_id, VisibleOptions::default()).await?;
    let other = visible_company(&ctx, &place, merge_id, VisibleOptions::default()).await?;
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let mut pick = Map::new();
    if let Some(given) = input.get("pick").and_then(Value::as_object) {
        for (field, side) in given {
            let known = STANDARD.contains(&field.as_str()) || defs.iter().any(|d| &d.key == field);
            if !known || hidden.contains(field) {
                return Err(invalid(format!("pick.{field}"), format!("There is no field \"{field}\".")).into());
            }
            pick.insert(field.clone(), side.clone());
        }
    }
    let merged = merge_values(&keep, &other, &pick, &defs);
    let moves = move_counts(&ctx, db, &place, &keep, &other).await?;
    let id = new_id();
    let (sub, account, saved_id) = (place.sub_account_id.clone(), place.account_id.clone(), id.clone());
    let (kept_id, merged_id, keep_version, merge_version) = (keep.record.id.clone(), other.record.id.clone(), keep.record.version, other.record.version);
    let pick_value = Value::Object(pick);
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(
                "INSERT INTO company_merge_previews (sub_account_id, account_id, id, keep_id, merge_id, keep_version, merge_version, pick)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[text(&sub), text(&account), text(&saved_id), text(&kept_id), text(&merged_id), Param::from(keep_version), Param::from(merge_version), Param::json(&pick_value)],
            )
            .await?;
            Ok(())
        })
    }));
    Ok(json!({
        "id": id,
        "keepId": keep.record.id,
        "mergeId": other.record.id,
        "values": values_out(&merged, &defs, &hidden),
        "moves": moves,
        "blockers": [],
    }))
}

async fn saved_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let saved = one(
        db,
        "SELECT keep_id, merge_id, pick FROM company_merge_previews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(input.get("id").and_then(Value::as_str).unwrap_or(""))],
    )
    .await?;
    let Some(saved) = saved else { return Err(not_found().into()) };
    let (keep_id, merge_id) = (saved.string("keep_id"), saved.string("merge_id"));
    for id in [&keep_id, &merge_id] {
        visible_company(&ctx, &place, id, VisibleOptions { lock: false, trash: true }).await?;
    }
    let hidden = hidden_keys(&load_fields(db, &place, Some(KIND), LoadFields::default()).await?, &ctx.visibility);
    let mut pick = saved.value("pick").as_object().cloned().unwrap_or_default();
    pick.retain(|field, _| !hidden.contains(field));
    Ok(json!({ "keepId": keep_id, "mergeId": merge_id, "pick": pick }))
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let preview_id = input.get("previewId").and_then(Value::as_str).unwrap_or("");
    let saved = one(
        db,
        "SELECT keep_id, merge_id, keep_version, merge_version, pick FROM company_merge_previews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(preview_id)],
    )
    .await?;
    let Some(saved) = saved else { return Err(not_found().into()) };
    let (keep_id, merge_id) = (saved.string("keep_id"), saved.string("merge_id"));
    lock_owner_change(db, &place, &[keep_id.clone(), merge_id.clone()]).await?;
    let keep = visible_company(&ctx, &place, &keep_id, VisibleOptions { lock: true, trash: false }).await?;
    let other = visible_company(&ctx, &place, &merge_id, VisibleOptions { lock: true, trash: false }).await?;
    for (side, expected) in [(&keep, saved.i64("keep_version").unwrap_or(0)), (&other, saved.i64("merge_version").unwrap_or(0))] {
        if side.record.version != expected {
            return Err(invalid(
                "previewId",
                format!("{} changed since the preview (version {}, not {expected}). Preview the merge again.", side.row.typed.name, side.record.version),
            )
            .into());
        }
    }
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let pick = saved.value("pick").as_object().cloned().unwrap_or_default();
    let merged = merge_values(&keep, &other, &pick, &defs);
    if merged.typed.domain != keep.row.typed.domain {
        refuse_domain_clash(&ctx, &place, merged.typed.domain.as_deref(), &[keep.record.id.clone(), other.record.id.clone()], "previewId").await?;
    }
    let keep_before = attachments_of(db, &place, &keep.record.id, LOGGED).await?;
    let other_before = attachments_of(db, &place, &other.record.id, LOGGED).await?;
    move_attachments(db, &place, &other.record.id, &keep.record.id).await?;
    move_folders_and_conversations(db, &place, &other.record.id, &keep.record.id).await?;
    let after = [attachments_of(db, &place, &keep.record.id, LOGGED).await?, attachments_of(db, &place, &other.record.id, LOGGED).await?];
    let [keep_sides, other_sides] = attached_across([keep_before, other_before], after);
    follow_merge(&ctx, &place, &RecordMerge { kind: KIND.to_owned(), kept_id: keep.record.id.clone(), merged_id: other.record.id.clone(), kept_owner_id: None }).await?;
    let other_shared = SharedState { deleted_at: Some(iso_ms(database_now(db).await?)), ..state_of(&other.record.shared()) };
    let lines = save_states(
        db,
        &place,
        &[StateChange { record: keep.record.clone(), next: merged.shared.clone() }, StateChange { record: other.record.clone(), next: other_shared.clone() }],
        &defs_of(defs.clone()),
        SaveOptions::default(),
    )
    .await?;
    let mut versions: HashMap<String, i64> = lines.iter().map(|l| (l.record_id.clone(), l.version_after)).collect();
    if !versions.contains_key(&keep.record.id) {
        let bumped = bump_versions(db, &place, std::slice::from_ref(&keep.record.id)).await?.get(&keep.record.id).copied().unwrap_or(keep.record.version + 1);
        versions.insert(keep.record.id.clone(), bumped);
    }
    write_typed(db, &place, &keep.record.id, &merged.typed).await?;
    let keep_was = state_of(&keep.record.shared());
    log_company(
        &ctx,
        &keep.record.id,
        Some(&CompanyState { typed: &keep.row.typed, shared: &keep_was, version: keep.record.version, attached: Some(&keep_sides.0) }),
        &CompanyState {
            typed: &merged.typed,
            shared: &merged.shared,
            version: versions.get(&keep.record.id).copied().unwrap_or(keep.record.version + 1),
            attached: Some(&keep_sides.1),
        },
    );
    let other_was = state_of(&other.record.shared());
    log_company(
        &ctx,
        &other.record.id,
        Some(&CompanyState { typed: &other.row.typed, shared: &other_was, version: other.record.version, attached: Some(&other_sides.0) }),
        &CompanyState {
            typed: &other.row.typed,
            shared: &other_shared,
            version: versions.get(&other.record.id).copied().unwrap_or(other.record.version + 1),
            attached: Some(&other_sides.1),
        },
    );
    for opportunity_id in opportunities_of(&ctx, &other.record.id).await? {
        call_or_fail(&ctx, "opportunities.update", json!({ "id": opportunity_id, "companyId": keep.record.id }), &[], Some(&opportunity_id)).await?;
    }
    let mut event = BusinessEventInput::new("companies.merged", json_object(&json!({ "keptId": keep.record.id, "mergedId": other.record.id })));
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(keep.record.id.clone());
    ctx.activity.event(event);
    read_company(db, &place, Source::Ids(std::slice::from_ref(&keep.record.id)), &ctx.visibility).await
}

pub fn merge_tools() -> Vec<Tool> {
    let moves = z::object([
        ("links", z::number().int()),
        ("notes", z::number().int()),
        ("files", z::number().int()),
        ("tags", z::number().int()),
        ("tasks", z::number().int()),
        ("opportunities", z::number().int()),
        ("conversations", z::number().int()),
    ]);
    vec![
        record_tool(Tool {
            name: "companies.duplicates.list",
            title: "List likely duplicate Companies",
            description: "Pairs of Companies that share a phone, have emails on the same domain, or have the same name, most likely first, with the reasons. Only pairs of Companies you may both see; dismissed pairs are left out.",
            input: z::object([]),
            output: z::object([("pairs", z::array(COMPANY_PAIR.clone()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.duplicates.dismiss",
            title: "Mark a pair of Companies as not duplicates",
            description: "Takes a pair off the likely duplicates, for everyone in the Sub-account. It is not suggested again.",
            input: z::object([("id", ID.clone())]),
            output: COMPANY_PAIR.clone(),
            tables: vec!["company_duplicate_dismissals"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "companies", action: RoleAction::Edit },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(dismiss),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.merge.preview",
            title: "Preview a merge of two Companies",
            description: "Shows what merging mergeId into keepId gives: the kept Company's values (pick switches a field to the other's), and how many links, notes, files, tags, Tasks, Opportunities and conversations move over. Fields your Role hides keep the kept Company's value, or the other's when that is empty. Apply it with companies.merge.apply.",
            input: z::object([("keepId", ID.clone()), ("mergeId", ID.clone()), ("pick", pick_input())]),
            output: z::object([
                ("id", ID.clone()),
                ("keepId", ID.clone()),
                ("mergeId", ID.clone()),
                ("values", z::record(z::string(), z::unknown())),
                ("moves", moves),
                ("blockers", z::array(z::string())),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::Delete },
            examples: vec![json!({ "keepId": EXAMPLE_ID, "mergeId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
            handler: handler(preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.merge.previews.get",
            title: "Get a merge preview of two Companies",
            description: "Which Company a preview from companies.merge.preview keeps, which it merges into it, and whose value it picks for each field given.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("keepId", ID.clone()), ("mergeId", ID.clone()), ("pick", z::record(z::string(), z::enumeration(&["keep", "merge"])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::View },
            exposure: Exposure::Unlisted { reason: "Names the Companies of a merge waiting for a person." },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(saved_preview),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.merge.apply",
            title: "Merge two Companies",
            description: "Applies a merge preview in one change: links, notes, files, tags and Opportunities move to the kept Company and the other is removed. Refused when either Company changed since the preview. It can be undone.",
            input: z::object([("previewId", ID.clone())]),
            output: COMPANY.clone(),
            answer_replay: replay(),
            tables: vec!["records", "companies", "record_state", "record_tags", "record_followers", "record_note_records", "record_links", "record_files", "custom_field_index"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "companies", action: RoleAction::Delete },
            examples: vec![json!({ "previewId": EXAMPLE_ID })],
            handler: handler(apply),
            ..Tool::default()
        }),
    ]
}
