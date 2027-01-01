// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::uuidv7;
use madops_base::record::visitor_fields::carry_visitor_fields;
use madops_base::record::{
    AttachmentsOptions, EXAMPLE_ID, FieldDef, ID, LoadFields, LoadedRecord, Place, RECORD_ID, RecordInfo, RecordMerge, RecordUndoTarget, Restored, SaveOptions, SharedState,
    StateChange, assignment_visibility, attached_across, attachments_of, bump_versions, check_merge, db_of, derived_id, doubles_of, find_records, follow_merge, hidden_keys, invalid, json_param, load_fields, lock_owner_change,
    merged_into, move_attachments, not_found, one, place_of, record_follow_ons, record_tool, row_iso, rows, save_states, state_of, tags_by_ids, text, values_by_key,
};
use madops_base::json::JsonObject;
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Exposure, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contact::{attached_json, defs_of, replayed_contact, visible_contact};
use crate::rules::{limit_agent_deletes, limit_agent_removals};
use crate::schemas::{contact, duplicate_group, duplicate_pair};
use crate::score::{bounded_score, lock_scores, move_score_events, write_score};
use crate::store::{ContactRow, ContactState, KIND, Typed, hidden_own, log_contact, name_of, read_contact, typed_of, without_hidden, write_typed};
use crate::tools::privacy::{checked_channel, reached_by, set_by_staff};
use crate::tools::same::{BUYERS_NEAR, typed_on_orders};
use crate::values::ContactValue;

pub const PAIR_KIND: &str = "contact-duplicate-pair";

pub fn pair_id(place: &Place, a: &str, b: &str) -> String {
    let (first, second) = if js::cmp16(a, b).is_lt() { (a, b) } else { (b, a) };
    derived_id(&["contact-duplicate-pair", &place.account_id, &place.sub_account_id, first, second])
}

struct Candidate {
    first: String,
    second: String,
    shared: Vec<Value>,
    same_name: bool,
    newest: String,
}

async fn candidates(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<Candidate>, Error> {
    let visibility = &ctx.visibility;
    let viewer = if visibility.only_assigned { visibility.viewer_id.clone() } else { None };
    if visibility.only_assigned && viewer.is_none() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        r#"WITH alike AS (
       SELECT NULL AS kind, name AS value, id FROM (
         SELECT id, name, count(*) OVER (PARTITION BY name) AS n
         FROM (SELECT c.id, nullif(lower(btrim(coalesce(c.first_name, '') || ' ' || coalesce(c.last_name, ''))), '') COLLATE "C" AS name FROM contacts c
               WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.erased_at IS NULL) named
         WHERE name IS NOT NULL
       ) x WHERE n > 1
       UNION ALL
       SELECT kind, value, contact_id FROM (
         SELECT kind, value, contact_id, count(*) OVER (PARTITION BY kind, value) AS n FROM contact_values WHERE sub_account_id = $1 AND account_id = $2
       ) x WHERE n > 1
     ), sets AS (
       SELECT x.kind, x.value, array_agg(x.id ORDER BY r.at DESC, x.id) AS ids, array_agg(r.at ORDER BY r.at DESC, x.id) AS made, count(*) AS size
       FROM alike x CROSS JOIN LATERAL (
         SELECT r.created_at AS at FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = x.id AND r.kind = 'contact' AND r.deleted_at IS NULL AND ($3::uuid IS NULL
              OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = $3::uuid)
              OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id AND f.user_id = $3::uuid))
         OFFSET 0
       ) r
       GROUP BY x.kind, x.value HAVING count(*) > 1
     ), newer AS (
       SELECT s.kind, s.value, s.ids, s.made, a.id, a.at, a.n, row_number() OVER (PARTITION BY s.kind IS NULL ORDER BY a.at DESC) AS place
       FROM sets s, unnest(s.ids, s.made) WITH ORDINALITY a(id, at, n)
       WHERE a.n < s.size AND (s.kind IS NOT NULL OR (a.n - 1) * s.size - a.n * (a.n - 1) / 2 < (SELECT 1000 + count(*) FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL))
     ), pairs AS (
       SELECT least(a.id, b.id) AS first, greatest(a.id, b.id) AS second, max(a.at) AS newest, max(b.at) AS oldest,
              json_agg(json_build_object('field', a.kind, 'value', a.value) ORDER BY a.kind, a.value) FILTER (WHERE a.kind IS NOT NULL) AS shared
       FROM newer a, unnest(a.ids[a.n + 1:], a.made[a.n + 1:]) b(id, at)
       WHERE a.kind IS NOT NULL OR a.place <= (SELECT 1000 + count(*) FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL)
       GROUP BY 1, 2
     )
     SELECT p.first, p.second, p.shared, p.same_name, p.newest FROM (
       SELECT p.*, p.shared IS NULL OR coalesce(
                (SELECT nullif(lower(btrim(coalesce(c.first_name, '') || ' ' || coalesce(c.last_name, ''))), '') FROM contacts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = p.first AND c.erased_at IS NULL)
                = (SELECT nullif(lower(btrim(coalesce(c.first_name, '') || ' ' || coalesce(c.last_name, ''))), '') FROM contacts c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = p.second AND c.erased_at IS NULL), false) AS same_name FROM pairs p
       WHERE (p.first, p.second) NOT IN (SELECT first_id, second_id FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL)
     ) p
     ORDER BY least(1, coalesce(json_array_length(p.shared), 0) * 0.45 + CASE WHEN p.same_name THEN 0.4 ELSE 0 END) DESC, p.newest DESC, p.oldest DESC
     LIMIT 1000"#,
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(viewer)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| Candidate {
            first: r.string("first"),
            second: r.string("second"),
            shared: r.value("shared").as_array().cloned().unwrap_or_default(),
            same_name: r.bool("same_name").unwrap_or(false),
            newest: row_iso(r, "newest").unwrap_or_default(),
        })
        .collect())
}

fn score_of(c: &Candidate) -> f64 {
    (c.shared.len() as f64 * 0.45 + if c.same_name { 0.4 } else { 0.0 }).min(1.0)
}

struct Pair {
    id: String,
    contact_ids: (String, String),
    shared: Vec<Value>,
    score: f64,
}

impl Pair {
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "contactIds": [self.contact_ids.0, self.contact_ids.1], "shared": self.shared, "score": self.score })
    }
}

async fn visible_pairs(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<Pair>, Error> {
    let unseen = hidden_own(&ctx.visibility.hidden_fields.iter().cloned().collect());
    let mut found = candidates(ctx, db, place).await?;
    if !unseen.contains("phone") {
        let typed = typed_on_orders(ctx, db, place).await?;
        let ids: Vec<String> = typed.iter().flat_map(|(a, b, _)| [a.clone(), b.clone()]).collect();
        let (made, dismissed) = (find_records(db, place, &ids, false).await?, dismissed_among(db, place, &ids).await?);
        for (a, b, phone) in typed {
            let pair = if a < b { (a, b) } else { (b, a) };
            let reason = json!({ "field": "order-phone", "value": phone });
            if let Some(known) = found.iter_mut().find(|c| c.first == pair.0 && c.second == pair.1) {
                known.shared.push(reason);
            } else if !dismissed.contains(&pair) {
                let newest = [&pair.0, &pair.1].into_iter().filter_map(|id| made.get(id)).map(|r| r.created_at.clone()).max().unwrap_or_default();
                found.push(Candidate { first: pair.0, second: pair.1, shared: vec![reason], same_name: false, newest });
            }
        }
    }
    let ids: Vec<String> = found.iter().flat_map(|c| [c.first.clone(), c.second.clone()]).collect();
    let seen = assignment_visibility(ctx, db, place, &ids).await?;
    let mut pairs: Vec<(Pair, String)> = found
        .iter()
        .filter(|c| seen.get(&c.first).copied().unwrap_or(false) && seen.get(&c.second).copied().unwrap_or(false))
        .map(|c| {
            let shared = c.shared.iter().filter(|v| !v.get("field").and_then(Value::as_str).is_some_and(|f| unseen.contains(f))).cloned().collect();
            (Pair { id: pair_id(place, &c.first, &c.second), contact_ids: (c.first.clone(), c.second.clone()), shared, score: score_of(c) }, c.newest.clone())
        })
        .collect();
    pairs.sort_by(|(a, an), (b, bn)| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| bn.cmp(an)));
    Ok(pairs.into_iter().map(|(pair, _)| pair).collect())
}

struct Group {
    field: String,
    value: String,
    contact_ids: Vec<String>,
}

impl Group {
    fn to_json(&self) -> Value {
        json!({ "field": self.field, "value": self.value, "contactIds": self.contact_ids })
    }
}

fn drop_dismissed(ids: &[String], dismissed: &BTreeSet<(String, String)>) -> Vec<String> {
    let mut left: Vec<String> = ids.to_vec();
    loop {
        let paired = |id: &String, others: &[String]| {
            others.iter().any(|other| {
                let pair = if js::cmp16(id, other).is_lt() { (id.clone(), other.clone()) } else { (other.clone(), id.clone()) };
                other != id && !dismissed.contains(&pair)
            })
        };
        let kept: Vec<String> = left.iter().filter(|id| paired(id, &left)).cloned().collect();
        if kept.len() == left.len() {
            return kept;
        }
        left = kept;
    }
}

async fn dismissed_among(db: &Db, place: &Place, ids: &[String]) -> Result<BTreeSet<(String, String)>, Error> {
    Ok(rows(
        db,
        "SELECT first_id, second_id FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND first_id = ANY ($3::uuid[]) AND second_id = ANY ($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?
    .iter()
    .map(|r| (r.string("first_id"), r.string("second_id")))
    .collect())
}

async fn visible_groups(ctx: &Ctx, db: &Db, place: &Place) -> Result<Vec<Group>, Error> {
    let visibility = &ctx.visibility;
    let viewer = if visibility.only_assigned { visibility.viewer_id.clone() } else { None };
    if visibility.only_assigned && viewer.is_none() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "WITH live AS (
       SELECT r.id, r.created_at FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.kind = 'contact' AND r.deleted_at IS NULL
         AND ($3::uuid IS NULL
              OR EXISTS (SELECT 1 FROM record_state s WHERE s.sub_account_id = r.sub_account_id AND s.account_id = r.account_id AND s.record_id = r.id AND s.owner_id = $3::uuid)
              OR EXISTS (SELECT 1 FROM record_followers f WHERE f.sub_account_id = r.sub_account_id AND f.account_id = r.account_id AND f.record_id = r.id AND f.user_id = $3::uuid))
     ), v AS (
       SELECT cv.kind, cv.value, cv.contact_id, live.created_at FROM contact_values cv JOIN live ON live.id = cv.contact_id
       WHERE cv.sub_account_id = $1 AND cv.account_id = $2
     ), shared AS (
       SELECT kind, value FROM v GROUP BY kind, value HAVING count(DISTINCT contact_id) > 1 ORDER BY count(DISTINCT contact_id) DESC, kind, value LIMIT 400
     )
     SELECT v.kind, v.value, v.contact_id
     FROM v JOIN shared s ON s.kind = v.kind AND s.value = v.value
     JOIN contacts c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = v.contact_id
     ORDER BY v.kind, v.value, nullif(btrim(coalesce(c.first_name, '') || coalesce(c.last_name, '')), '') IS NULL, v.created_at, v.contact_id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(viewer)],
    )
    .await?;
    let mut grouped: madops_base::indexmap::IndexMap<(String, String), Vec<String>> = madops_base::indexmap::IndexMap::new();
    for r in &found {
        let ids = grouped.entry((r.string("kind"), r.string("value"))).or_default();
        let id = r.string("contact_id");
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let all: Vec<String> = grouped.values().flatten().cloned().collect();
    let seen = assignment_visibility(ctx, db, place, &all).await?;
    let unseen = hidden_own(&ctx.visibility.hidden_fields.iter().cloned().collect());
    let dismissed = dismissed_among(db, place, &all).await?;
    let mut groups: Vec<Group> = grouped
        .into_iter()
        .filter(|((field, _), _)| !unseen.contains(field))
        .map(|((field, value), ids)| {
            let visible: Vec<String> = ids.into_iter().filter(|id| seen.get(id).copied().unwrap_or(false)).collect();
            Group { field, value, contact_ids: drop_dismissed(&visible, &dismissed) }
        })
        .filter(|g| g.contact_ids.len() > 1)
        .collect();
    groups.sort_by(|a, b| b.contact_ids.len().cmp(&a.contact_ids.len()));
    Ok(groups)
}

struct Dismissal {
    version: i64,
}

async fn dismissal_version(db: &Db, place: &Place, id: &str) -> Result<Option<Dismissal>, Error> {
    let row = one(
        db,
        "SELECT version, deleted_at FROM contact_duplicate_dismissals WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.map(|r| Dismissal { version: r.i64("version").unwrap_or(0) }))
}

async fn set_dismissed(db: &Db, place: &Place, id: &str, dismissed: bool) -> Result<i64, Error> {
    let row = one(
        db,
        &format!(
            "UPDATE contact_duplicate_dismissals SET deleted_at = {}, version = version + 1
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
        let dismissed = state.get("dismissed").and_then(Value::as_bool) == Some(true);
        Ok(Restored { version: set_dismissed(db, place, record_id, dismissed).await?, also_changed: None, put: None })
    }
}

const STANDARD: [&str; 12] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "dateOfBirth", "photoFileId", "address", "timeZone", "source"];

type Picked = Map<String, Value>;

fn picks_other(pick: &Picked, field: &str) -> bool {
    pick.get(field).and_then(Value::as_str) == Some("merge")
}

fn empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

fn choose_value<'a>(theirs_wins: bool, mine: Option<&'a Value>, theirs: Option<&'a Value>) -> Option<&'a Value> {
    if theirs_wins {
        if empty(theirs) { mine } else { theirs }
    } else if empty(mine) {
        theirs
    } else {
        mine
    }
}

fn union(first: &[ContactValue], second: &[ContactValue], primary: Option<&str>) -> Vec<ContactValue> {
    let mut out: Vec<ContactValue> = first.iter().map(|v| ContactValue { primary: false, ..v.clone() }).collect();
    for v in second {
        if !out.iter().any(|o| o.value == v.value) {
            out.push(ContactValue { primary: false, ..v.clone() });
        }
    }
    let chosen = out.iter().position(|v| Some(v.value.as_str()) == primary).or(if out.is_empty() { None } else { Some(0) });
    if let Some(at) = chosen {
        out[at].primary = true;
    }
    out
}

fn sorted_unique(a: &[String], b: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in a.iter().chain(b) {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out.sort_by(|x, y| js::cmp16(x, y));
    out
}

struct Merged {
    typed: Typed,
    shared: SharedState,
    score: i64,
}

fn standard_of(t: &Typed) -> Map<String, Value> {
    t.to_json().as_object().cloned().unwrap_or_default()
}

async fn owner_spoke(ctx: &Ctx, contact: &LoadedRecord<ContactRow>) -> Result<Option<String>, Error> {
    let owner = json!(contact.record.owner_id);
    let read = |tool: &'static str, input: Value| async move { Ok::<Value, Error>(ctx.tools().call(tool, input).await?.into_result().unwrap_or(Value::Null)) };
    let listed = read("conversations.list", json!({ "filter": { "contactId": contact.row.id }, "limit": 5 })).await?;
    let mut last: Option<String> = None;
    for conversation in listed["conversations"].as_array().into_iter().flatten() {
        let said = read("conversations.messages.list", json!({ "conversationId": conversation["id"], "sort": "newest", "limit": 50 })).await?;
        let at = said["messages"].as_array().into_iter().flatten().find(|m| {
            m["author"]["kind"] == "user" && m["author"]["id"] == owner && m["kind"] != "comment" && (m["call"].is_null() || m["call"]["result"] == "answered")
        });
        last = last.max(at.and_then(|m| m["at"].as_str()).map(str::to_owned));
    }
    Ok(last)
}

async fn owner_after(ctx: &Ctx, keep: &LoadedRecord<ContactRow>, other: &LoadedRecord<ContactRow>) -> Result<Option<String>, Error> {
    let (Some(mine), Some(theirs)) = (&keep.record.owner_id, &other.record.owner_id) else {
        return Ok(keep.record.owner_id.clone().or_else(|| other.record.owner_id.clone()));
    };
    Ok(Some(if mine != theirs && owner_spoke(ctx, other).await? > owner_spoke(ctx, keep).await? { theirs.clone() } else { mine.clone() }))
}

async fn dnd_brought(ctx: &Ctx, from: &LoadedRecord<ContactRow>, with: &LoadedRecord<ContactRow>) -> Result<Vec<String>, Error> {
    let (own, others) = (typed_of(&from.row), typed_of(&with.row));
    let more = |group: &str| reached_by(&others, group).iter().any(|held| !reached_by(&own, group).contains(held));
    if !own.dnd.iter().any(|group| more(group)) {
        return Ok(own.dnd);
    }
    let read = ctx.tools().call(BLOCKS, json!({ "contactId": from.row.id })).await?.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden])?.unwrap_or_default();
    let blocks = read["blocks"].as_array().map_or(&[][..], Vec::as_slice);
    let mut theirs = merged_into(db_of(ctx)?, &place_of(&ctx.tenant)?, &from.row.id).await?;
    theirs.push(from.row.id.clone());
    let mut out = Vec::new();
    for group in &own.dnd {
        let stopped = checked_channel(group).is_some_and(|c| blocks.iter().any(|b| b["channel"] == c && b["rule"] != "dnd" && b["every"] == true && b["aiOnly"] == false && b["onlyAt"].is_null()));
        let mut stays = !(more(group) && stopped);
        for id in &theirs {
            stays = stays || set_by_staff(ctx, id, group).await?;
        }
        if stays {
            out.push(group.clone());
        }
    }
    Ok(out)
}

async fn dnd_after(ctx: &Ctx, keep: &LoadedRecord<ContactRow>, other: &LoadedRecord<ContactRow>) -> Result<Vec<String>, Error> {
    Ok(sorted_unique(&dnd_brought(ctx, keep, other).await?, &dnd_brought(ctx, other, keep).await?))
}

fn merge_values(keep: &LoadedRecord<ContactRow>, other: &LoadedRecord<ContactRow>, owner_id: Option<String>, dnd: Vec<String>, pick: &Picked, defs: &[FieldDef]) -> Merged {
    let k = typed_of(&keep.row);
    let o = typed_of(&other.row);
    let (kj, oj) = (standard_of(&k), standard_of(&o));
    let chosen = |field: &str| choose_value(picks_other(pick, field), kj.get(field), oj.get(field)).cloned().unwrap_or(Value::Null);
    let as_text = |field: &str| chosen(field).as_str().map(str::to_owned);
    let mut typed = k.clone();
    typed.first_name = as_text("firstName");
    typed.last_name = as_text("lastName");
    typed.email = as_text("email");
    typed.phone = as_text("phone");
    typed.type_ = as_text("type").unwrap_or_default();
    typed.city = as_text("city");
    typed.company_name = as_text("companyName");
    typed.date_of_birth = as_text("dateOfBirth");
    typed.photo_file_id = as_text("photoFileId");
    typed.address = Some(chosen("address")).filter(|a| !a.is_null());
    typed.time_zone = as_text("timeZone");
    typed.source = as_text("source");
    typed.emails = union(&k.emails, &o.emails, typed.email.as_deref());
    typed.phones = union(&k.phones, &o.phones, typed.phone.as_deref());
    let mut handles = k.handles.clone();
    handles.extend(o.handles.iter().filter(|h| !k.handles.iter().any(|x| x.channel == h.channel && x.value == h.value)).cloned());
    typed.handles = handles;
    typed.email = typed.emails.iter().find(|v| v.primary).map(|v| v.value.clone());
    typed.phone = typed.phones.iter().find(|v| v.primary).map(|v| v.value.clone());
    typed.dnd = dnd;
    typed.confirmed = sorted_unique(&k.confirmed, &o.confirmed);
    let mut fields: JsonObject = keep.record.fields.clone();
    for def in defs {
        if def.type_ == "calculated" {
            continue;
        }
        let value = choose_value(picks_other(pick, &def.key), keep.record.fields.get(&def.id), other.record.fields.get(&def.id)).cloned();
        if empty(value.as_ref()) {
            fields.shift_remove(&def.id);
        } else if let Some(value) = value {
            fields.insert(def.id.clone(), value);
        }
    }
    let shared = SharedState {
        owner_id,
        follower_ids: sorted_unique(&keep.record.follower_ids, &other.record.follower_ids),
        tag_ids: sorted_unique(&keep.record.tag_ids, &other.record.tag_ids),
        fields,
        deleted_at: None,
    };
    let score = bounded_score(engagement(&keep.row) + engagement(&other.row));
    Merged { typed, shared, score }
}

fn engagement(row: &ContactRow) -> f64 {
    row.engagement_score.as_f64().or_else(|| row.engagement_score.as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0)
}

fn values_out(merged: &Merged, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Value {
    let mut typed = standard_of(&merged.typed);
    typed.insert("engagementScore".into(), json!(merged.score));
    let mut out = without_hidden(&Value::Object(typed), hidden).as_object().cloned().unwrap_or_default();
    out.insert("ownerId".into(), json!(merged.shared.owner_id));
    out.insert("followerIds".into(), json!(merged.shared.follower_ids));
    for def in defs {
        if !hidden.contains(&def.key) && def.deleted_at.is_none() {
            out.insert(def.key.clone(), merged.shared.fields.get(&def.id).cloned().unwrap_or(Value::Null));
        }
    }
    Value::Object(out)
}

const BLOCKS: &str = "consent.blocks.list";
const MERGE_READS: [&str; 4] = ["memberships.members.get", "conversations.list", "conversations.messages.list", BLOCKS];

async fn is_member(ctx: &Ctx, contact_id: &str) -> Result<bool, Error> {
    let got = ctx.tools().call("memberships.members.get", json!({ "contactId": contact_id })).await?;
    match got.into_result() {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool | ErrorCode::Forbidden) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

struct Blockers {
    blockers: Vec<String>,
    moves: madops_base::indexmap::IndexMap<String, i64>,
}

async fn merge_blockers(ctx: &Ctx, place: &Place, keep: &LoadedRecord<ContactRow>, other: &LoadedRecord<ContactRow>) -> Result<Blockers, Error> {
    let mut blockers = Vec::new();
    let keep_member = is_member(ctx, &keep.row.id).await?;
    let other_member = is_member(ctx, &other.row.id).await?;
    if keep_member && other_member {
        blockers.push(format!(
            "{} and {} are both Members of the Client Portal, and portal sign-ins are never combined: remove one of them from the portal first.",
            name_of(&keep.row),
            name_of(&other.row)
        ));
    } else if other_member {
        blockers.push(format!("{} is a Member of the Client Portal and would lose it: keep {} instead (swap which Contact stays).", name_of(&other.row), name_of(&other.row)));
    }
    let checked = check_merge(ctx, place, &RecordMerge { kind: KIND.to_owned(), kept_id: keep.row.id.clone(), merged_id: other.row.id.clone(), kept_owner_id: None }).await?;
    blockers.extend(checked.blockers);
    Ok(Blockers { blockers, moves: checked.moves })
}

const MOVING: [(&str, &str); 25] = [
    ("messages", "Its messages, but for mail you may not read."),
    ("calls", "Its calls and voicemails."),
    ("appointments", "Its appointments, past ones too."),
    ("opportunities", ""),
    ("tasks", ""),
    ("invoices", "Its invoices and repeating invoices."),
    ("payments", ""),
    ("orders", ""),
    ("subscriptions", ""),
    ("cards", "Its saved cards."),
    ("giftCards", ""),
    ("documents", "Its signed and closed documents, listed on the kept Contact from then on."),
    ("workflows", "The workflows it is in now."),
    ("reviews", ""),
    ("submissions", "The other Contact's form submissions, live and in the trash."),
    ("checkouts", "Its form answers kept for a payment, waiting or paid."),
    ("registrations", "Its webinar registrations."),
    ("channels", "The community channels it is in."),
    ("affiliates", "Its enrolments as an affiliate of a program, in the trash or not."),
    (
        "referrals",
        "The affiliate referrals naming it as the customer, those of its affiliates the merge closes into the kept Contact's affiliate of the same program, and those of its affiliates naming the kept Contact as the customer, which the merge only marks as self-referrals (a mark alone counts).",
    ),
    ("commissions", "The affiliate commissions naming it as the customer, and those of its closed affiliates in no payout still waiting on the provider."),
    ("notes", ""),
    ("tags", ""),
    ("links", ""),
    ("files", ""),
];

const LOGGED: AttachmentsOptions = AttachmentsOptions { trashed_notes: true, folders_and_conversations: false };

async fn move_counts(db: &Db, place: &Place, keep: &RecordInfo, other: &RecordInfo, moved: &madops_base::indexmap::IndexMap<String, i64>) -> Result<Value, Error> {
    let mine = attachments_of(db, place, &keep.id, AttachmentsOptions::default()).await?;
    let theirs = attachments_of(db, place, &other.id, AttachmentsOptions::default()).await?;
    let link_ids: BTreeSet<&String> = mine.links.iter().map(|l| &l.id).collect();
    let doubles: Vec<String> = doubles_of(db, place, &other.id, &keep.id).await?.iter().map(|d| d.string("behind")).collect();
    let new_tags: Vec<String> = other.tag_ids.iter().filter(|t| !keep.tag_ids.contains(t)).cloned().collect();
    let tags = tags_by_ids(db, place, &new_tags, false).await?.iter().filter(|t| t.deleted_at.is_none()).count();
    let mut out = Map::new();
    for (what, _) in MOVING {
        out.insert(what.to_owned(), json!(moved.get(what).copied().unwrap_or(0)));
    }
    out.insert("notes".into(), json!(theirs.notes.iter().filter(|n| !mine.notes.contains(n)).count()));
    out.insert("tags".into(), json!(tags));
    out.insert("links".into(), json!(theirs.links.iter().filter(|l| !link_ids.contains(&l.id) && !doubles.contains(&l.id)).count()));
    out.insert("files".into(), json!(theirs.files.len()));
    Ok(Value::Object(out))
}

fn checked_pick(given: Option<&Value>, defs: &[FieldDef], hidden: &BTreeSet<String>) -> Result<Picked, Error> {
    let mut pick = Picked::new();
    let own = hidden_own(hidden);
    for (field, side) in given.and_then(Value::as_object).into_iter().flatten() {
        let known = STANDARD.contains(&field.as_str()) || defs.iter().any(|d| &d.key == field);
        if !known || hidden.contains(field) || own.contains(field) {
            return Err(invalid(format!("pick.{field}"), format!("There is no field \"{field}\".")).into());
        }
        pick.insert(field.clone(), side.clone());
    }
    Ok(pick)
}

const SAME_CONTACT: &str = "A merge needs two different Contacts; mergeId is the same Contact as keepId.";

fn pick_input() -> z::Schema {
    json_param(z::record(z::string(), z::enumeration(&["keep", "merge"]))).optional().describe("Per field (standard name or custom key), whose value to keep.")
}

const GROUPS_SHOWN: usize = 200;

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pairs = visible_pairs(&ctx, db, &place).await?;
    let groups = visible_groups(&ctx, db, &place).await?;
    Ok(json!({
        "pairs": pairs.iter().take(200).map(Pair::to_json).collect::<Vec<_>>(),
        "groups": groups.iter().take(GROUPS_SHOWN).map(Group::to_json).collect::<Vec<_>>(),
    }))
}

async fn dismiss(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let pair = match (input["id"].as_str(), ids_in(input.get("contactIds")).as_slice()) {
        (Some(id), []) => visible_pairs(&ctx, db, &place).await?.into_iter().find(|p| p.id == id).ok_or_else(not_found)?,
        (None, [a, b]) => {
            for id in [a, b] {
                visible_contact(&ctx, &place, id, false, false).await?;
            }
            Pair { id: pair_id(&place, a, b), contact_ids: (a.clone(), b.clone()), shared: Vec::new(), score: 0.0 }
        }
        _ => return Err(invalid("id", "Give a pair from contacts.duplicates.list (id), or the two different Contacts (contactIds), not both.").into()),
    };
    let mut ids = [pair.contact_ids.0.clone(), pair.contact_ids.1.clone()];
    ids.sort_by(|a, b| js::cmp16(a, b));
    let [first, second] = ids;
    db.query(
        "INSERT INTO contact_duplicate_dismissals (sub_account_id, account_id, id, first_id, second_id, dismissed_by_kind, dismissed_by_id, deleted_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, now()) ON CONFLICT DO NOTHING",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&pair.id),
            text(&first),
            text(&second),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
        ],
    )
    .await?;
    let before = dismissal_version(db, &place, &pair.id).await?;
    let version = set_dismissed(db, &place, &pair.id, true).await?;
    let snap = json!({ "contactIds": [first, second], "dismissed": true });
    let was = before.as_ref().filter(|b| b.version > 1).map(|_| json!({ "contactIds": [first, second], "dismissed": false }).as_object().cloned().unwrap_or_default());
    ctx.activity.change(madops_base::context::ChangeLine::new(PAIR_KIND, &pair.id, was, snap.as_object().cloned(), before.map(|b| b.version), version));
    Ok(pair.to_json())
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let keep_id = input["keepId"].as_str().unwrap_or("");
    let merge_id = input["mergeId"].as_str().unwrap_or("");
    if keep_id == merge_id {
        return Err(invalid("mergeId", SAME_CONTACT).into());
    }
    let keep = visible_contact(&ctx, &place, keep_id, false, false).await?;
    let other = visible_contact(&ctx, &place, merge_id, false, false).await?;
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let pick = checked_pick(input.get("pick").filter(|p| !p.is_null()), &defs, &hidden)?;
    let merged = merge_values(&keep, &other, owner_after(&ctx, &keep, &other).await?, dnd_after(&ctx, &keep, &other).await?, &pick, &defs);
    let blockers = merge_blockers(&ctx, &place, &keep, &other).await?;
    let moves = move_counts(db, &place, &keep.record, &other.record, &blockers.moves).await?;
    let id = uuidv7();
    let (saved_place, saved_id, kept_id, merged_id, keep_version, merge_version, picked) =
        (place.clone(), id.clone(), keep.record.id.clone(), other.record.id.clone(), keep.record.version, other.record.version, Value::Object(pick.clone()).to_string());
    ctx.keep(Box::new(move |tx: Db| {
        Box::pin(async move {
            tx.query(
                "INSERT INTO contact_merge_previews (sub_account_id, account_id, id, keep_id, merge_id, keep_version, merge_version, pick)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[
                    text(&saved_place.sub_account_id),
                    text(&saved_place.account_id),
                    text(&saved_id),
                    text(&kept_id),
                    text(&merged_id),
                    Param::from(keep_version),
                    Param::from(merge_version),
                    text(&picked),
                ],
            )
            .await?;
            Ok(())
        })
    }));
    Ok(json!({ "id": id, "keepId": keep.record.id, "mergeId": other.record.id, "values": values_out(&merged, &defs, &hidden), "moves": moves, "blockers": blockers.blockers }))
}

async fn saved_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let saved = one(
        db,
        "SELECT keep_id, merge_id, pick FROM contact_merge_previews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(input["id"].as_str().unwrap_or(""))],
    )
    .await?;
    let Some(saved) = saved else { return Err(not_found().into()) };
    let (keep_id, merge_id) = (saved.string("keep_id"), saved.string("merge_id"));
    for id in [&keep_id, &merge_id] {
        visible_contact(&ctx, &place, id, false, true).await?;
    }
    let hidden = hidden_keys(&load_fields(db, &place, Some(KIND), LoadFields::default()).await?, &ctx.visibility);
    let own = hidden_own(&hidden);
    let mut pick = saved.value("pick").as_object().cloned().unwrap_or_default();
    pick.retain(|field, _| !hidden.contains(field) && !own.contains(field));
    Ok(json!({ "keepId": keep_id, "mergeId": merge_id, "pick": pick }))
}

struct Target {
    keep_id: String,
    merge_id: String,
    versions: Option<(i64, i64)>,
    pick: Option<Picked>,
}

async fn apply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = |key: &str| input.get(key).filter(|v| !v.is_null());
    let target = if let Some(preview_id) = given("previewId").and_then(Value::as_str) {
        if given("keepId").is_some() || given("mergeId").is_some() || given("pick").is_some() {
            return Err(invalid("previewId", "Give a preview (previewId), or the two Contacts to merge (keepId, mergeId, pick), not both.").into());
        }
        let saved = one(
            db,
            "SELECT keep_id, merge_id, keep_version, merge_version, pick FROM contact_merge_previews WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(preview_id)],
        )
        .await?;
        let Some(saved) = saved else { return Err(not_found().into()) };
        Target {
            keep_id: saved.string("keep_id"),
            merge_id: saved.string("merge_id"),
            versions: Some((saved.i64("keep_version").unwrap_or(0), saved.i64("merge_version").unwrap_or(0))),
            pick: Some(saved.value("pick").as_object().cloned().unwrap_or_default()),
        }
    } else {
        let Some(keep_id) = given("keepId").and_then(Value::as_str) else {
            return Err(invalid("keepId", "Name the Contact that stays (keepId) and the one merged into it (mergeId), or give a preview (previewId).").into());
        };
        let Some(merge_id) = given("mergeId").and_then(Value::as_str) else {
            return Err(invalid("mergeId", "Name the Contact merged into keepId (mergeId), or give a preview (previewId).").into());
        };
        if keep_id == merge_id {
            return Err(invalid("mergeId", SAME_CONTACT).into());
        }
        Target { keep_id: keep_id.to_owned(), merge_id: merge_id.to_owned(), versions: None, pick: None }
    };
    let refused_at = if target.versions.is_none() { "mergeId" } else { "previewId" };
    lock_owner_change(db, &place, &[target.keep_id.clone(), target.merge_id.clone()]).await?;
    if !ctx.via.iter().any(|outer| outer == "contacts.merge.many") {
        limit_agent_deletes(&ctx, db, &place).await?;
    }
    let keep = visible_contact(&ctx, &place, &target.keep_id, true, false).await?;
    let other = visible_contact(&ctx, &place, &target.merge_id, true, false).await?;
    if let Some((keep_version, merge_version)) = target.versions {
        for (side, expected) in [(&keep, keep_version), (&other, merge_version)] {
            if side.record.version != expected {
                return Err(invalid("previewId", format!("{} changed since the preview (version {}, not {expected}). Preview the merge again.", name_of(&side.row), side.record.version)).into());
            }
        }
    }
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let pick = match target.pick {
        Some(pick) => pick,
        None => checked_pick(given("pick"), &defs, &hidden_keys(&defs, &ctx.visibility))?,
    };
    if let Some(blocked) = merge_blockers(&ctx, &place, &keep, &other).await?.blockers.into_iter().next() {
        return Err(invalid(refused_at, blocked).into());
    }
    let merged = merge_values(&keep, &other, owner_after(&ctx, &keep, &other).await?, dnd_after(&ctx, &keep, &other).await?, &pick, &defs);
    let keep_before = attachments_of(db, &place, &keep.record.id, LOGGED).await?;
    let other_before = attachments_of(db, &place, &other.record.id, LOGGED).await?;
    move_attachments(db, &place, &other.record.id, &keep.record.id).await?;
    let after = [attachments_of(db, &place, &keep.record.id, LOGGED).await?, attachments_of(db, &place, &other.record.id, LOGGED).await?];
    let [keep_sides, other_sides] = attached_across([keep_before, other_before], after);

    follow_merge(
        &ctx,
        &place,
        &RecordMerge { kind: KIND.to_owned(), kept_id: keep.record.id.clone(), merged_id: other.record.id.clone(), kept_owner_id: Some(merged.shared.owner_id.clone()) },
    )
    .await?;
    let scores = lock_scores(db, &place, &[keep.record.id.clone(), other.record.id.clone()]).await?;
    let kept_score = scores.get(&keep.record.id).map_or(0, |s| s.score);
    let score = bounded_score((kept_score + scores.get(&other.record.id).map_or(0, |s| s.score)) as f64);
    if score != kept_score {
        write_score(db, &place, &keep.record.id, score).await?;
    }
    move_score_events(db, &place, &other.record.id, &keep.record.id).await?;
    let mut other_shared = state_of(&other.record.shared());
    other_shared.deleted_at = Some(iso_ms(database_now(db).await?));
    let lines = save_states(
        db,
        &place,
        &[StateChange { record: keep.record.clone(), next: merged.shared.clone() }, StateChange { record: other.record.clone(), next: other_shared.clone() }],
        &defs_of(&defs),
        SaveOptions::default(),
    )
    .await?;
    let mut versions: madops_base::indexmap::IndexMap<String, i64> = lines.iter().map(|l| (l.record_id.clone(), l.version_after)).collect();
    record_follow_ons(&ctx, &lines, &[keep.record.id.clone(), other.record.id.clone()], None);
    if !versions.contains_key(&keep.record.id) {
        let bumped = bump_versions(db, &place, std::slice::from_ref(&keep.record.id)).await?.get(&keep.record.id).copied().unwrap_or(keep.record.version + 1);
        versions.insert(keep.record.id.clone(), bumped);
    }
    write_typed(db, &place, &keep.record.id, &merged.typed).await?;
    log_contact(
        &ctx,
        &keep.record.id,
        Some(&ContactState {
            typed: typed_of(&keep.row),
            shared: state_of(&keep.record.shared()),
            version: keep.record.version,
            attached: Some(attached_json(&keep_sides.0)),
            score: Some(json!(kept_score)),
        }),
        &ContactState {
            typed: merged.typed.clone(),
            shared: merged.shared.clone(),
            version: versions.get(&keep.record.id).copied().unwrap_or(keep.record.version + 1),
            attached: Some(attached_json(&keep_sides.1)),
            score: Some(json!(score)),
        },
    );
    log_contact(
        &ctx,
        &other.record.id,
        Some(&ContactState { typed: typed_of(&other.row), shared: state_of(&other.record.shared()), version: other.record.version, attached: Some(attached_json(&other_sides.0)), score: None }),
        &ContactState {
            typed: typed_of(&other.row),
            shared: other_shared,
            version: versions.get(&other.record.id).copied().unwrap_or(other.record.version + 1),
            attached: Some(attached_json(&other_sides.1)),
            score: None,
        },
    );
    let mut event = BusinessEventInput::new("contacts.merged", json!({ "keptId": keep.record.id, "mergedId": other.record.id }).as_object().cloned().unwrap_or_default());
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(keep.record.id.clone());
    ctx.activity.event(event);
    let none = BTreeSet::new();
    let mut source = json!({ "id": other.record.id });
    let mut destination = json!({ "id": keep.record.id });
    if let (Some(s), Some(d)) = (source.as_object_mut(), destination.as_object_mut()) {
        s.extend(standard_of(&typed_of(&other.row)));
        s.insert("fields".into(), Value::Object(values_by_key(&defs, &other.record.fields, &none)));
        d.extend(standard_of(&merged.typed));
        d.insert("fields".into(), Value::Object(values_by_key(&defs, &merged.shared.fields, &none)));
    }
    carry_visitor_fields(db, &place, &source, &place, &destination).await?;
    read_contact(db, &place, &keep.record.id, &ctx.visibility).await
}

pub const MANY_MAX: usize = 100;

fn ids_in(value: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    }
    out
}

async fn many(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let keep_id = input["keepId"].as_str().unwrap_or("").to_owned();
    let merge_ids = ids_in(input.get("mergeIds"));
    if merge_ids.contains(&keep_id) {
        return Err(invalid("mergeIds", "mergeIds names the Contact that stays (keepId); list only the Contacts merged into it.").into());
    }
    let winners: Map<String, Value> = input.get("pick").and_then(Value::as_object).cloned().unwrap_or_default();
    let defs = load_fields(db, &place, Some(KIND), LoadFields::default()).await?;
    let fields_given: Map<String, Value> = winners.keys().map(|k| (k.clone(), json!("keep"))).collect();
    checked_pick(Some(&Value::Object(fields_given)), &defs, &hidden_keys(&defs, &ctx.visibility))?;
    for (field, winner) in &winners {
        let named = winner.as_str().unwrap_or("");
        if named != keep_id && !merge_ids.iter().any(|id| id == named) {
            return Err(invalid(format!("pick.{field}"), "Pick the value of the Contact that stays (keepId) or of one merged into it (mergeIds).").into());
        }
    }
    limit_agent_removals(&ctx, db, &place, merge_ids.len() as i64).await?;
    visible_contact(&ctx, &place, &keep_id, false, false).await?;
    for merge_id in &merge_ids {
        let pick: Map<String, Value> = winners.iter().filter(|(_, w)| w.as_str() == Some(merge_id.as_str())).map(|(field, _)| (field.clone(), json!("merge"))).collect();
        let done = ctx
            .tools()
            .call_with(
                "contacts.merge.apply",
                json!({ "keepId": keep_id, "mergeId": merge_id, "pick": pick }),
                NestedCallOptions { key: Some(format!("merge:{merge_id}")), ..NestedCallOptions::default() },
            )
            .await?;
        if let Err(error) = done.into_result() {
            if error.approval.is_some() || error.code == ErrorCode::ApprovalRequired {
                return Err(error.into());
            }
            let name = match error.code {
                ErrorCode::NotFound | ErrorCode::Forbidden => String::new(),
                _ => visible_contact(&ctx, &place, merge_id, false, false).await.ok().map(|c| name_of(&c.row)).unwrap_or_default(),
            };
            let who = if name.is_empty() { format!("Contact {merge_id}") } else { format!("{name} ({merge_id})") };
            return Err(ToolError::new(error.code, format!("{who} could not be merged, so none were: {}", error.message)).with_fields(vec![FieldProblem::new("mergeIds", error.message.clone())]).into());
        }
    }
    let kept = read_contact(db, &place, &keep_id, &ctx.visibility).await?;
    Ok(json!({ "contact": kept, "mergedIds": merge_ids }))
}

async fn replayed_many(saved: Value, ctx: Ctx) -> Result<Value, Error> {
    let contact = replayed_contact(ctx, saved.get("contact").cloned().unwrap_or(Value::Null)).await?;
    Ok(json!({ "contact": contact, "mergedIds": saved.get("mergedIds").cloned().unwrap_or_else(|| json!([])) }))
}

fn int_with(description: &str) -> z::Schema {
    z::number().int().describe(description)
}

pub fn merge_tools() -> Vec<Tool> {
    let list = record_tool(Tool {
        name: "contacts.duplicates.list",
        title: "List likely duplicates",
        description: "Pairs of Contacts that share an email or phone, or have the same name, or of whom one typed the other's phone on an order (order-phone), most likely first (up to 200), and groups: every Contact holding the same email, phone or handle, largest first (up to 200). Merge a group into one with contacts.merge.many. Only Contacts you may see; dismissed pairs are left out.",
        input: z::object([]),
        output: z::object([("pairs", z::array(duplicate_pair())), ("groups", z::array(duplicate_group()))]),
        tables: vec![],
        includes: vec![BUYERS_NEAR],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });

    let dismiss = record_tool(Tool {
        name: "contacts.duplicates.dismiss",
        title: "Mark a pair as not duplicates",
        description: "Takes a pair off the likely duplicates, for everyone in the Sub-account: they are different people, and it stays so.",
        input: z::object([
            ("id", ID.clone().optional().describe("A pair from contacts.duplicates.list.")),
            ("contactIds", z::array(RECORD_ID.clone()).min(2).max(2).optional().describe("Or the two Contacts, such as those contacts.duplicates.maybe names.")),
        ]),
        output: duplicate_pair(),
        tables: vec!["contact_duplicate_dismissals"],
        includes: vec![BUYERS_NEAR],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(dismiss),
        ..Tool::default()
    });

    let preview = record_tool(Tool {
        name: "contacts.merge.preview",
        title: "Preview a merge",
        description: "Shows what merging mergeId into keepId gives: the kept Contact's values (pick switches a field to the other's), and how many of everything move over (moves: messages, calls, appointments, Opportunities, Tasks, invoices, payments and the rest), and what blocks the merge (blockers: two Members of the Client Portal, whose sign-ins are never combined; what another module keeps for the other Contact that cannot move, such as a card link still waiting for its card). Fields your Role hides keep the kept Contact's value, or the other's when that is empty. Apply it with contacts.merge.apply.",
        input: z::object([("keepId", ID.clone()), ("mergeId", ID.clone()), ("pick", pick_input())]),
        output: z::object([
            ("id", ID.clone()),
            ("keepId", ID.clone()),
            ("mergeId", ID.clone()),
            ("values", z::record(z::string(), z::unknown())),
            (
                "moves",
                z::object(MOVING.map(|(what, says)| (what, if says.is_empty() { z::number().int() } else { int_with(says) }))),
            ),
            ("blockers", z::array(z::string())),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        includes: MERGE_READS.to_vec(),
        examples: vec![json!({ "keepId": EXAMPLE_ID, "mergeId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
        handler: handler(preview),
        ..Tool::default()
    });

    let saved = record_tool(Tool {
        name: "contacts.merge.previews.get",
        title: "Get a merge preview",
        description: "Which Contact a preview from contacts.merge.preview keeps, which it merges into it, and whose value it picks for each field given.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("keepId", ID.clone()), ("mergeId", ID.clone()), ("pick", z::record(z::string(), z::enumeration(&["keep", "merge"])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        exposure: Exposure::Unlisted { reason: "Names the Contacts of a merge waiting for a person." },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(saved_preview),
        ..Tool::default()
    });

    let apply = record_tool(Tool {
        name: "contacts.merge.apply",
        title: "Merge two Contacts",
        description: "Applies a merge preview in one change, or merges mergeId into keepId at once (with pick) as their preview would show them now: notes, links, files and tags, and what other modules keep for the other Contact (its conversations, Opportunities, appointments, Tasks, invoices and payments, form submissions, reviews, workflow Enrollments), move to the kept Contact and the other is removed. Consent and opt-outs stay with each phone and email, but a stop to marketing by text, WhatsApp or call then holds for every number of the kept Contact. Refused when either Contact changed since the preview, or while what blocks the merge still holds. It can be undone.",
        input: z::object([
            ("previewId", ID.clone().optional().describe("A preview from contacts.merge.preview, applied as it showed. Or give keepId and mergeId instead.")),
            ("keepId", RECORD_ID.clone().optional().describe("Without a preview: the Contact that stays.")),
            ("mergeId", RECORD_ID.clone().optional().describe("Without a preview: the Contact merged into keepId and removed.")),
            ("pick", pick_input()),
        ]),
        output: contact(),
        answer_replay: Some(Arc::new(|saved: Value, ctx: Ctx, _input: Value| Box::pin(replayed_contact(ctx, saved)))),
        tables: vec![
            "records",
            "contacts",
            "contact_values",
            "record_state",
            "record_tags",
            "record_followers",
            "record_note_records",
            "record_links",
            "record_files",
            "custom_field_index",
            "contact_scores",
            "contact_score_events",
        ],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        includes: MERGE_READS.to_vec(),
        examples: vec![json!({ "previewId": EXAMPLE_ID }), json!({ "keepId": EXAMPLE_ID, "mergeId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" })],
        handler: handler(apply),
        ..Tool::default()
    });

    let many = record_tool(Tool {
        name: "contacts.merge.many",
        title: "Merge many Contacts into one",
        description: "Merges every Contact in mergeIds (up to 100) into keepId, one after another, each exactly as contacts.merge.apply merges a pair: notes, links, files, tags and what other modules keep for them (conversations, Opportunities, appointments, Tasks, invoices, payments, form submissions, reviews, workflow Enrollments) move to the kept Contact, and the others are removed. pick names, per field (standard name or custom key), the Contact whose value wins; any other field keeps the kept Contact's value, or the first merged Contact's when it has none. Each merge raises contacts.merged. Nothing is merged when any one of them cannot be, and the answer names it. One Activity log entry holds them all, and undoing it puts every Contact back.",
        input: z::object([
            ("keepId", RECORD_ID.clone().describe("The Contact that stays.")),
            ("mergeIds", z::array(RECORD_ID.clone()).min(1).max(MANY_MAX as f64).describe("The Contacts merged into keepId and removed.")),
            ("pick", json_param(z::record(z::string(), RECORD_ID.clone())).optional().describe("Per field, the Contact (keepId or one of mergeIds) whose value the kept Contact takes.")),
        ]),
        output: z::object([("contact", contact()), ("mergedIds", z::array(ID.clone()))]),
        answer_replay: Some(Arc::new(|saved: Value, ctx: Ctx, _input: Value| Box::pin(replayed_many(saved, ctx)))),
        tables: vec![
            "records",
            "contacts",
            "contact_values",
            "record_state",
            "record_tags",
            "record_followers",
            "record_note_records",
            "record_links",
            "record_files",
            "custom_field_index",
            "contact_scores",
            "contact_score_events",
        ],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        includes: vec!["contacts.merge.apply"],
        examples: vec![json!({ "keepId": EXAMPLE_ID, "mergeIds": ["0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c", "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1d"], "pick": { "firstName": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c" } })],
        handler: handler(many),
        ..Tool::default()
    });

    vec![list, dismiss, preview, saved, apply, many]
}

