// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::record::access::is_admin;
use madops_base::record::state::Restored;
use madops_base::record::util::acting_user;
use madops_base::record::{MergeCheck, Place, RecordMerge, RecordUndoTarget, db_of, forbidden, json_object, not_found, one, rows, text};
use madops_base::shared::form_fields::{fields_for, same_answer};
use madops_base::shared::js;
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use crate::access::{Opened, opened_for, opened_for_each, opens};
use crate::members::{is_member, member_row};
use crate::store::{Find, ListOptions, MEMBERSHIPS, ObjectPatch, ObjectRow, get_object, list_objects, log_object, update_object};
use crate::util::{at, at_opt, big, event, iso_value, spread, strings_of, unique, with};

pub const GROUP_MEMBER_LINE: &str = "membership-group-member";

pub fn rule() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            z::object([
                ("id", z::string().min(1).max(40)),
                ("kind", z::literal("words")),
                ("words", z::array(z::string().min(1).max(100)).min(1).max(500)),
                ("on", z::boolean().default(false)),
            ]),
            z::object([
                ("id", z::string().min(1).max(40)),
                ("kind", z::literal("links-from-new-members")),
                ("days", z::number().int().min(1).max(365)),
                ("on", z::boolean().default(false)),
            ]),
        ],
    )
}

pub fn step() -> Schema {
    z::object([
        ("id", z::string().min(1).max(40)),
        ("label", z::string().min(1).max(200)),
        ("kind", z::enumeration(&["introduce", "post", "lesson", "event", "custom"])),
        ("lessonId", z::uuid().nullable().default(Value::Null)),
    ])
}

pub const JOIN_TYPES: [&str; 3] = ["text", "choice", "checkbox"];
pub const MAX_JOIN_QUESTIONS: usize = 10;

pub fn join_question() -> Schema {
    fields_for(&JOIN_TYPES).pick(&["key", "type", "required", "multiline"]).extend([
        ("label", z::string().trim().min(1).max(500)),
        ("options", z::array(z::string().trim().min(1).max(200)).max(50).optional()),
    ])
}

pub fn join_question_out() -> Schema {
    z::object([
        ("key", z::string()),
        ("label", z::string()),
        ("type", z::enumeration(&JOIN_TYPES)),
        ("required", z::boolean().optional()),
        ("multiline", z::boolean().optional()),
        ("options", z::array(z::string()).optional()),
    ])
}

fn free_key(taken: &mut BTreeSet<String>) -> String {
    let mut n = 1;
    loop {
        let key = format!("q{n}");
        if !taken.contains(&key) {
            taken.insert(key.clone());
            return key;
        }
        n += 1;
    }
}

fn text_question(key: String, label: &str) -> Value {
    json!({ "key": key, "label": label, "type": "text", "required": true, "multiline": true })
}

pub fn join_questions(stored: Option<&Value>) -> Vec<Value> {
    let list: Vec<Value> = stored.and_then(Value::as_array).cloned().unwrap_or_default();
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for q in &list {
        if let Some(key) = q.as_object().and_then(|o| o.get("key")).and_then(Value::as_str) {
            taken.insert(key.to_owned());
        }
    }
    let mut out = Vec::new();
    for q in &list {
        if let Value::String(label) = q {
            if !js::trim(label).is_empty() {
                let key = free_key(&mut taken);
                out.push(text_question(key, label));
            }
            continue;
        }
        let Some(r) = q.as_object() else { continue };
        let (Some(Value::String(key)), Some(Value::String(label))) = (r.get("key"), r.get("label")) else { continue };
        let kind = match r.get("type") {
            Some(Value::String(t)) if JOIN_TYPES.contains(&t.as_str()) => t.clone(),
            _ => "text".to_owned(),
        };
        let mut field = Map::new();
        field.insert("key".into(), json!(key));
        field.insert("label".into(), json!(label));
        field.insert("type".into(), json!(kind));
        if let Some(Value::Bool(b)) = r.get("required") {
            field.insert("required".into(), json!(b));
        }
        if let Some(Value::Bool(b)) = r.get("multiline") {
            field.insert("multiline".into(), json!(b));
        }
        if let Some(Value::Array(options)) = r.get("options") {
            field.insert("options".into(), Value::Array(options.iter().filter(|o| o.is_string()).cloned().collect()));
        }
        out.push(Value::Object(field));
    }
    out
}

pub fn asked_questions(sent: &[Value], was: &[Value]) -> Vec<Value> {
    let mut taken: BTreeSet<String> = sent.iter().filter_map(|q| q.get("key").and_then(Value::as_str)).map(str::to_owned).collect();
    let kept: Vec<Value> = sent
        .iter()
        .map(|q| {
            let Value::String(label) = q else { return q.clone() };
            let same = was.iter().find(|w| w.get("label").and_then(Value::as_str) == Some(label.as_str()) && !taken.contains(w.get("key").and_then(Value::as_str).unwrap_or(""))).cloned();
            if let Some(s) = &same {
                taken.insert(s.get("key").and_then(Value::as_str).unwrap_or("").to_owned());
            }
            same.unwrap_or_else(|| q.clone())
        })
        .collect();
    kept.into_iter()
        .map(|q| match &q {
            Value::String(label) => {
                let key = free_key(&mut taken);
                text_question(key, label)
            }
            _ => q,
        })
        .collect()
}

pub fn join_question_problems(questions: &[Value], at_path: &str) -> Option<(String, String)> {
    let mut keys: BTreeSet<String> = BTreeSet::new();
    for (i, q) in questions.iter().enumerate() {
        let key = q.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
        if keys.contains(&key) {
            return Some((format!("{at_path}.{i}.key"), format!("Another question already has the key \"{key}\": give each question its own key.")));
        }
        keys.insert(key);
        let kind = q.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "text" && q.get("options").and_then(Value::as_array).is_none_or(Vec::is_empty) {
            return Some((format!("{at_path}.{i}.options"), format!("\"{}\" needs at least one option to pick.", q.get("label").and_then(Value::as_str).unwrap_or(""))));
        }
    }
    None
}

fn answer_words(q: &Value, value: Option<&Value>) -> String {
    let options: Vec<Value> = q.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    let spelled = |v: &Value| -> String {
        match v {
            Value::String(s) => options.iter().find(|o| same_answer(o, v)).and_then(Value::as_str).map_or_else(|| js::trim(s).to_owned(), str::to_owned),
            _ => String::new(),
        }
    };
    match value {
        Some(Value::Array(items)) => items.iter().map(spelled).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Some(Value::Bool(b)) => if *b { "Yes".to_owned() } else { String::new() },
        Some(v) => spelled(v),
        None => String::new(),
    }
}

pub fn answer_rows(questions: &[Value], answers: &Value) -> Value {
    Value::Array(
        questions
            .iter()
            .map(|q| {
                let key = q.get("key").and_then(Value::as_str).unwrap_or("");
                json!({ "question": q.get("label").cloned().unwrap_or(Value::Null), "answer": answer_words(q, madops_base::shared::own::own(answers.as_object(), key)) })
            })
            .collect(),
    )
}

pub fn default_community() -> Value {
    json!({
        "description": "",
        "coverUrl": null,
        "joinPolicy": "invite",
        "questions": [],
        "listed": false,
        "allowDms": true,
        "terms": "",
        "ownerId": null,
        "hostIds": [],
        "rules": [],
        "welcome": { "on": false, "message": "", "hostId": null, "steps": [] },
        "mature": false,
    })
}

pub fn default_channel() -> Value {
    json!({ "description": "", "kind": "open", "memberIds": [], "premium": false })
}

pub fn community_data(row: &ObjectRow) -> Value {
    let base = spread(&default_community(), &row.data);
    let welcome = match row.data.get("welcome") {
        None | Some(Value::Null) => json!({}),
        Some(w) => w.clone(),
    };
    with(&base, vec![("welcome", spread(&default_community()["welcome"], &welcome))])
}

pub fn channel_data(row: &ObjectRow) -> Value {
    spread(&default_channel(), &row.data)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupMemberRow {
    pub community_id: String,
    pub contact_id: String,
    pub status: String,
    pub answers: Value,
    pub terms_accepted_at: Option<i64>,
    pub joined_at: Option<i64>,
    pub left_at: Option<i64>,
    pub welcomed_at: Option<i64>,
    pub version: i64,
}

impl GroupMemberRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            community_id: row.string("community_id"),
            contact_id: row.string("contact_id"),
            status: row.string("status"),
            answers: row.value("answers"),
            terms_accepted_at: row.ms("terms_accepted_at"),
            joined_at: row.ms("joined_at"),
            left_at: row.ms("left_at"),
            welcomed_at: row.ms("welcomed_at"),
            version: big(row, "version"),
        }
    }
}

const GM_COLUMNS: &str = "g.community_id, g.contact_id, g.status, g.answers, g.terms_accepted_at, g.joined_at, g.left_at, g.welcomed_at, g.version";

pub async fn group_member(db: &Db, place: &Place, community_id: &str, contact_id: &str, lock: bool) -> Result<Option<GroupMemberRow>, Error> {
    let sql = format!(
        "SELECT {GM_COLUMNS} FROM membership_group_members g WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.community_id = $3 AND g.contact_id = $4 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(community_id), text(contact_id)]).await?.map(|r| GroupMemberRow::from_row(&r)))
}

pub async fn group_members(db: &Db, place: &Place, community_id: &str, status: Option<&str>) -> Result<Vec<GroupMemberRow>, Error> {
    let sql = format!(
        "SELECT {GM_COLUMNS} FROM membership_group_members g WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.community_id = $3 {} ORDER BY g.created_at, g.contact_id",
        if status.is_some() { "AND g.status = $4" } else { "" }
    );
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id), text(community_id)];
    if let Some(status) = status {
        params.push(text(status));
    }
    Ok(rows(db, &sql, &params).await?.iter().map(GroupMemberRow::from_row).collect())
}

#[derive(Clone, Debug)]
pub struct GroupWrite {
    pub status: String,
    pub answers: Value,
    pub terms_accepted_at: Option<i64>,
    pub joined_at: Option<i64>,
    pub left_at: Option<i64>,
    pub welcomed_at: Option<i64>,
}

impl GroupWrite {
    pub fn of(row: &GroupMemberRow) -> Self {
        Self {
            status: row.status.clone(),
            answers: row.answers.clone(),
            terms_accepted_at: row.terms_accepted_at,
            joined_at: row.joined_at,
            left_at: row.left_at,
            welcomed_at: row.welcomed_at,
        }
    }
}

pub async fn put_group_member(db: &Db, place: &Place, at_ms: i64, community_id: &str, contact_id: &str, next: GroupWrite) -> Result<GroupMemberRow, Error> {
    let sql = format!(
        "INSERT INTO membership_group_members AS g (sub_account_id, account_id, community_id, contact_id, status, answers, terms_accepted_at, joined_at, left_at, welcomed_at, created_at, updated_at)\n     VALUES ($1, $2, $3, $4, $5, $6::jsonb, $7, $8, $9, $10, $11, $11)\n     ON CONFLICT (sub_account_id, account_id, community_id, contact_id) DO UPDATE SET status = EXCLUDED.status, answers = EXCLUDED.answers,\n       terms_accepted_at = EXCLUDED.terms_accepted_at, joined_at = EXCLUDED.joined_at, left_at = EXCLUDED.left_at, welcomed_at = EXCLUDED.welcomed_at,\n       updated_at = EXCLUDED.updated_at, version = g.version + 1\n     RETURNING {GM_COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(community_id),
            text(contact_id),
            text(&next.status),
            Param::json(&next.answers),
            at_opt(next.terms_accepted_at),
            at_opt(next.joined_at),
            at_opt(next.left_at),
            at_opt(next.welcomed_at),
            at(at_ms),
        ],
    )
    .await?;
    row.map(|r| GroupMemberRow::from_row(&r)).ok_or_else(|| Error::other("a group member row came back empty"))
}

pub async fn group_member_line_id(db: &Db, community_id: &str, contact_id: &str) -> Result<String, Error> {
    let row = one(db, "SELECT md5($1) AS hex", &[text(format!("{community_id}:{contact_id}"))]).await?;
    let hex = row.map(|r| r.string("hex")).unwrap_or_default();
    if hex.len() < 32 {
        return Err(Error::other("md5 gave no digest"));
    }
    Ok(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]))
}

fn gm_state(g: &GroupMemberRow) -> Value {
    json!({
        "communityId": g.community_id,
        "contactId": g.contact_id,
        "status": g.status,
        "answers": g.answers,
        "termsAcceptedAt": iso_value(g.terms_accepted_at),
        "joinedAt": iso_value(g.joined_at),
        "leftAt": iso_value(g.left_at),
        "welcomedAt": iso_value(g.welcomed_at),
    })
}

pub async fn log_group_member(ctx: &Ctx, before: Option<&GroupMemberRow>, after: &GroupMemberRow) -> Result<(), Error> {
    let id = group_member_line_id(db_of(ctx)?, &after.community_id, &after.contact_id).await?;
    ctx.activity.change(ChangeLine::new(GROUP_MEMBER_LINE, id, before.map(|b| json_object(&gm_state(b))), Some(json_object(&gm_state(after))), before.map(|b| b.version), after.version));
    Ok(())
}

fn date_text(value: Option<&Value>) -> Param {
    match value {
        Some(Value::String(s)) if !s.is_empty() => text(s),
        _ => Param::Null,
    }
}

pub struct GroupMemberUndo;

#[async_trait]
impl RecordUndoTarget for GroupMemberUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version FROM membership_group_members WHERE sub_account_id = $1 AND account_id = $2 AND (md5(community_id::text || ':' || contact_id::text))::uuid = $3 FOR UPDATE",
            &[text(&place.sub_account_id), text(&place.account_id), text(id)],
        )
        .await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let gone = one(
                db,
                "DELETE FROM membership_group_members WHERE sub_account_id = $1 AND account_id = $2 AND (md5(community_id::text || ':' || contact_id::text))::uuid = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id)],
            )
            .await?
            .ok_or_else(not_found)?;
            return Ok(Restored { version: big(&gone, "version") + 1, ..Restored::default() });
        }
        let answers = match state.get("answers") {
            None | Some(Value::Null) => json!([]),
            Some(a) => a.clone(),
        };
        let row = one(
            db,
            "UPDATE membership_group_members SET status = $4, answers = $5::jsonb, terms_accepted_at = $6, joined_at = $7, left_at = $8, welcomed_at = coalesce($9, welcomed_at), updated_at = now(), version = version + 1\n        WHERE sub_account_id = $1 AND account_id = $2 AND (md5(community_id::text || ':' || contact_id::text))::uuid = $3 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                Param::from(state.get("status").and_then(Value::as_str)),
                Param::json(&answers),
                date_text(state.get("termsAcceptedAt")),
                date_text(state.get("joinedAt")),
                date_text(state.get("leftAt")),
                date_text(state.get("welcomedAt")),
            ],
        )
        .await?
        .ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

pub fn in_group(status: Option<&str>, opened: &Opened, community_id: &str) -> bool {
    if status == Some("banned") || status == Some("left") {
        return false;
    }
    status == Some("active") || opens(opened, "community", community_id)
}

pub fn joined_as(data: &Value) -> &'static str {
    if data.get("joinPolicy").and_then(Value::as_str) == Some("open") { "active" } else { "offer" }
}

pub fn joined(status: &str) -> bool {
    status == "active" || status == "offer"
}

pub struct InGroup {
    pub contact_id: String,
    pub opened: Opened,
    pub row: Option<GroupMemberRow>,
}

pub async fn members_in(db: &Db, place: &Place, community_id: &str, at_ms: i64) -> Result<Vec<InGroup>, Error> {
    let by_contact: BTreeMap<String, GroupMemberRow> = group_members(db, place, community_id, None).await?.into_iter().map(|r| (r.contact_id.clone(), r)).collect();
    let live = rows(
        db,
        "SELECT contact_id FROM membership_members WHERE sub_account_id = $1 AND account_id = $2 AND status IN ('invited', 'active') ORDER BY contact_id",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let ids: Vec<String> = live.iter().map(|m| m.string("contact_id")).collect();
    let mut opened_by = opened_for_each(db, place, &ids, at_ms).await?;
    let mut out = Vec::new();
    for contact_id in ids {
        let Some(opened) = opened_by.remove(&contact_id) else { continue };
        let row = by_contact.get(&contact_id).cloned();
        if in_group(row.as_ref().map(|r| r.status.as_str()), &opened, community_id) {
            out.push(InGroup { contact_id, opened, row });
        }
    }
    Ok(out)
}

pub async fn groups_of(db: &Db, place: &Place, contact_id: &str, at_ms: i64) -> Result<Vec<String>, Error> {
    let live = one(
        db,
        "SELECT contact_id FROM membership_members WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status IN ('invited', 'active')",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    if live.is_none() {
        return Ok(Vec::new());
    }
    let communities = list_objects(db, place, "community", ListOptions::default()).await?;
    if communities.is_empty() {
        return Ok(Vec::new());
    }
    let Some(opened) = opened_for_each(db, place, &[contact_id.to_owned()], at_ms).await?.remove(contact_id) else { return Ok(Vec::new()) };
    let sql = format!("SELECT {GM_COLUMNS} FROM membership_group_members g WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.contact_id = $3");
    let mine: BTreeMap<String, GroupMemberRow> =
        rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?.iter().map(GroupMemberRow::from_row).map(|r| (r.community_id.clone(), r)).collect();
    Ok(communities.iter().filter(|c| in_group(mine.get(&c.id).map(|r| r.status.as_str()), &opened, &c.id)).map(|c| c.id.clone()).collect())
}

pub async fn in_group_now(db: &Db, place: &Place, community_id: &str, contact_id: &str, at_ms: i64) -> Result<bool, Error> {
    if !is_member(member_row(db, place, contact_id, false).await?.as_ref()) {
        return Ok(false);
    }
    let row = group_member(db, place, community_id, contact_id, false).await?;
    let opened = opened_for(db, place, contact_id, at_ms).await?;
    Ok(in_group(row.as_ref().map(|r| r.status.as_str()), &opened, community_id))
}

fn includes(list: &Value, id: &str) -> bool {
    list.as_array().is_some_and(|items| items.iter().any(|v| v.as_str() == Some(id)))
}

pub fn channel_open_to(channel: &ObjectRow, contact_id: &str, opened: &Opened) -> bool {
    let d = channel_data(channel);
    if d.get("premium").and_then(Value::as_bool).unwrap_or(false) && !opens(opened, "channel", &channel.id) {
        return false;
    }
    if d.get("kind").and_then(Value::as_str) == Some("private") {
        return includes(&d["memberIds"], contact_id);
    }
    true
}

pub fn channel_listed_to(channel: &ObjectRow, contact_id: &str, opened: &Opened) -> bool {
    let d = channel_data(channel);
    if d.get("kind").and_then(Value::as_str) == Some("private") {
        return includes(&d["memberIds"], contact_id);
    }
    d.get("premium").and_then(Value::as_bool).unwrap_or(false) || channel_open_to(channel, contact_id, opened)
}

pub async fn channels_of(db: &Db, place: &Place, community_id: &str) -> Result<Vec<ObjectRow>, Error> {
    list_objects(db, place, "channel", ListOptions::parents(vec![community_id.to_owned()])).await
}

pub const CHANNEL_ACCESS_GRANTED: &str = "memberships.channel.access-granted";
pub const CHANNEL_ACCESS_REVOKED: &str = "memberships.channel.access-revoked";

pub fn raise_channel_access(ctx: &Ctx, channel: &ObjectRow, before: Option<&Value>, after: &Value) {
    if after.get("kind").and_then(Value::as_str) != Some("private") {
        return;
    }
    let had: Vec<String> = match before {
        Some(b) if b.get("kind").and_then(Value::as_str) == Some("private") => strings_of(b, "memberIds"),
        _ => Vec::new(),
    };
    let now: Vec<String> = strings_of(after, "memberIds");
    let group_id = channel.parent_id.clone();
    let raise = |kind: &str, contact_id: &str| {
        event(ctx, kind, Some(("contact", contact_id)), json!({ "contactId": contact_id, "channelId": channel.id, "groupId": group_id, "communityId": group_id }));
    };
    for contact_id in &now {
        if !had.contains(contact_id) {
            raise(CHANNEL_ACCESS_GRANTED, contact_id);
        }
    }
    for contact_id in &had {
        if !now.contains(contact_id) {
            raise(CHANNEL_ACCESS_REVOKED, contact_id);
        }
    }
}

async fn channels_naming(db: &Db, place: &Place, contact_id: &str, lock: bool) -> Result<Vec<String>, Error> {
    let sql = format!(
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'channel' AND data->'memberIds' @> jsonb_build_array($3::text)\n      ORDER BY id{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?.iter().map(|r| r.string("id")).collect())
}

pub async fn follow_channel_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    for id in channels_naming(db, place, &merge.merged_id, true).await? {
        let before = get_object(db, place, "channel", &id, Find { trash: true, lock: false }).await?;
        let was = channel_data(&before);
        let members = strings_of(&was, "memberIds");
        if !members.contains(&merge.merged_id) {
            continue;
        }
        let member_ids = unique(&members.iter().map(|m| if *m == merge.merged_id { merge.kept_id.clone() } else { m.clone() }).collect::<Vec<_>>());
        let data = with(&was, vec![("memberIds", json!(member_ids))]);
        let after = update_object(db, place, &before, ctx.now(), ObjectPatch { data: Some(data), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(&before), &after);
    }
    Ok(())
}

pub async fn channel_merge_check(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<MergeCheck, Error> {
    if merge.kind != "contact" {
        return Ok(MergeCheck::default());
    }
    let named = channels_naming(db_of(ctx)?, place, &merge.merged_id, false).await?;
    let mut check = MergeCheck::default();
    if !named.is_empty() {
        check.moves.insert("channels".to_owned(), named.len() as i64);
    }
    Ok(check)
}

pub async fn blocked_by(db: &Db, place: &Place, contact_id: &str) -> Result<BTreeSet<String>, Error> {
    let found = rows(db, "SELECT blocked_id FROM membership_blocks WHERE sub_account_id = $1 AND account_id = $2 AND blocker_id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?;
    Ok(found.iter().map(|b| b.string("blocked_id")).collect())
}

pub fn hosts(data: &Value, user_id: Option<&str>) -> bool {
    let Some(user_id) = user_id else { return false };
    data.get("ownerId").and_then(Value::as_str) == Some(user_id) || includes(&data["hostIds"], user_id)
}

pub async fn require_may_transfer(ctx: &Ctx, place: &Place, owner_id: Option<&str>) -> Result<(), Error> {
    let me = acting_user(&ctx.tenant);
    if (me.is_none() || me.as_deref() != owner_id) && !is_admin(ctx, place, Some(MEMBERSHIPS)).await? {
        return Err(forbidden("Only the group's owner or an Admin can transfer its ownership.", None).into());
    }
    Ok(())
}

pub struct Held {
    pub rule: String,
    pub reason: String,
}

fn escape_js(word: &str) -> String {
    let mut out = String::new();
    for c in word.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

static LINKS: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?i-u:(https?://|www\.|[a-z0-9-]+\.(com|net|org|io|co|app|dev|me|info|biz)\b))").expect("the link pattern compiles"));

pub fn held_by(rules: &[Value], body: &str, joined_at: Option<i64>, at_ms: i64, only_on: bool) -> Option<Held> {
    let lower = js::to_lower(body);
    for rule in rules {
        if only_on && rule.get("on").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let id = rule.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = rule.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "words" {
            let hit = strings_of(rule, "words").iter().any(|w| {
                let pattern = format!(r"(^|[^\p{{L}}\p{{N}}]){}($|[^\p{{L}}\p{{N}}])", escape_js(&js::to_lower(w)));
                regex::Regex::new(&pattern).is_ok_and(|re| re.is_match(&lower))
            });
            if hit {
                return Some(Held { rule: id, reason: "It contains words this group does not allow. Edit it to post.".to_owned() });
            }
        }
        if kind == "links-from-new-members" {
            let days = rule.get("days").and_then(Value::as_f64).unwrap_or(0.0);
            let recent = joined_at.is_none_or(|j| ((at_ms - j) as f64) < days * 86_400_000.0);
            if recent && LINKS.is_match(body) {
                return Some(Held { rule: id, reason: format!("Links from Members who joined in the last {} days wait for a moderator.", madops_base::json::js_number(days)) });
            }
        }
    }
    None
}
