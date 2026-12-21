// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::state::Restored;
use madops_base::record::{Place, RecordUndoTarget, json_object, not_found, one, rows, text};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use crate::access::{NewEntitlement, OfferItem, Target, insert_entitlement, item, log_entitlement, unended_entitlement};
use crate::community::groups_of;
use crate::store::{ListOptions, ObjectRow, list_objects};
use crate::tools::common::actor;
use crate::util::{at, at_opt, big, event, iso, iso_value, ms_of, parsed};

pub const POINTS_LINE: &str = "membership-points";
pub const BADGE_AWARD_LINE: &str = "membership-badge-award";
pub const LEVEL_REACHED: &str = "memberships.level.reached";
pub const BADGE_AWARDED: &str = "memberships.badge.awarded";

pub fn level() -> Schema {
    z::object([
        ("level", z::number().int().min(2).max(100)),
        ("points", z::number().int().min(1).max(10_000_000)),
        ("unlocks", z::array(item()).max(50).default(json!([]))),
    ])
}

pub fn rules() -> Schema {
    z::object([
        ("post", z::number().int().min(0).max(1000).default(1)),
        ("comment", z::number().int().min(0).max(1000).default(1)),
        ("reactionReceived", z::number().int().min(0).max(1000).default(1)),
        ("lessonCompleted", z::number().int().min(0).max(1000).default(5)),
        ("quizPassed", z::number().int().min(0).max(1000).default(5)),
        ("levels", z::array(level()).max(50).default(json!([]))),
    ])
}

fn rule_of(reason: &str) -> &'static str {
    match reason {
        "post" => "post",
        "comment" => "comment",
        "reaction-received" => "reactionReceived",
        "lesson-completed" => "lessonCompleted",
        "quiz-passed" => "quizPassed",
        _ => "",
    }
}

pub struct RulesOf {
    pub row: Option<ObjectRow>,
    pub rules: Value,
}

pub async fn rules_of(db: &Db, place: &Place) -> Result<RulesOf, Error> {
    let row = list_objects(db, place, "points-rules", ListOptions::default()).await?.into_iter().next();
    let data = row.as_ref().map_or_else(|| json!({}), |r| r.data.clone());
    Ok(RulesOf { rules: parsed(&rules(), &data)?, row })
}

pub async fn balance_of(db: &Db, place: &Place, contact_id: &str) -> Result<i64, Error> {
    let row = one(db, "SELECT sum(points)::text AS total FROM membership_points WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)]).await?;
    Ok(row.and_then(|r| r.str("total")).and_then(|t| t.parse::<f64>().ok()).map_or(0, |f| f as i64))
}

fn levels(rules: &Value) -> Vec<Value> {
    rules.get("levels").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn num(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_f64).map_or(0, |f| f as i64)
}

pub fn level_of(rules: &Value, balance: i64) -> i64 {
    levels(rules).iter().filter(|l| balance >= num(l, "points")).fold(1, |max, l| max.max(num(l, "level")))
}

struct PointsRow {
    id: String,
    contact_id: String,
    points: i64,
    reason: String,
    reference: String,
    note: Option<String>,
}

impl PointsRow {
    fn from_row(row: &Row) -> Self {
        Self { id: row.string("id"), contact_id: row.string("contact_id"), points: row.i64("points").unwrap_or(0), reason: row.string("reason"), reference: row.string("ref"), note: row.str("note") }
    }
}

fn points_state(p: &PointsRow) -> Value {
    json!({ "contactId": p.contact_id, "points": p.points, "reason": p.reason, "ref": p.reference, "note": p.note })
}

fn log_points(ctx: &Ctx, after: &PointsRow) {
    ctx.activity.change(ChangeLine::new(POINTS_LINE, after.id.clone(), None, Some(json_object(&points_state(after))), None, 1));
}

pub struct PointsUndo;

#[async_trait]
impl RecordUndoTarget for PointsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT points FROM membership_points WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|_| 1))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if s.is_null() {
            one(db, "DELETE FROM membership_points WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.ok_or_else(not_found)?;
            return Ok(Restored { version: 2, ..Restored::default() });
        }
        let or = |k: &str, fallback: Value| match s.get(k) {
            None | Some(Value::Null) => fallback,
            Some(v) => v.clone(),
        };
        db.query(
            "INSERT INTO membership_points (sub_account_id, account_id, id, contact_id, points, reason, ref, note, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())\n       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET points = EXCLUDED.points",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                Param::from(s.get("contactId").cloned().unwrap_or(Value::Null)),
                Param::from(or("points", json!(0))),
                Param::from(or("reason", json!("adjustment"))),
                Param::from(or("ref", json!(id))),
                Param::from(or("note", Value::Null)),
            ],
        )
        .await?;
        Ok(Restored { version: 1, ..Restored::default() })
    }
}

#[derive(Clone, Debug, Default)]
pub struct AwardOptions {
    pub community_id: Option<String>,
    pub points: Option<i64>,
    pub note: Option<String>,
}

pub async fn award(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, reason: &str, reference: &str, options: AwardOptions) -> Result<i64, Error> {
    let RulesOf { rules, .. } = rules_of(db, place).await?;
    let points = if reason == "adjustment" { options.points.unwrap_or(0) } else { num(&rules, rule_of(reason)) };
    if points == 0 {
        return Ok(0);
    }
    let before = balance_of(db, place, contact_id).await?;
    let row = one(
        db,
        "INSERT INTO membership_points (sub_account_id, account_id, id, contact_id, points, reason, ref, community_id, note, by_principal, created_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11) ON CONFLICT (sub_account_id, account_id, contact_id, reason, ref) DO NOTHING\n     RETURNING id, contact_id, points, reason, ref, community_id, note, created_at",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(contact_id),
            Param::from(points),
            text(reason),
            text(reference),
            Param::from(options.community_id),
            Param::from(options.note),
            Param::json(&actor(ctx)),
            at(ctx.now()),
        ],
    )
    .await?;
    let Some(row) = row else { return Ok(0) };
    log_points(ctx, &PointsRow::from_row(&row));
    level_up(ctx, db, place, contact_id, &rules, before, before + points).await?;
    Ok(points)
}

pub fn level_up<'a>(ctx: &'a Ctx, db: &'a Db, place: &'a Place, contact_id: &'a str, rules: &'a Value, from: i64, to: i64) -> BoxFuture<'a, Result<(), Error>> {
    Box::pin(async move {
        let was = level_of(rules, from);
        let now = level_of(rules, to);
        if now <= was {
            return Ok(());
        }
        let mut group_ids: Option<Vec<String>> = None;
        for level in levels(rules).iter().filter(|l| num(l, "level") > was && num(l, "level") <= now) {
            let level_number = num(level, "level");
            for unlock in level.get("unlocks").and_then(Value::as_array).cloned().unwrap_or_default() {
                let Some(item) = OfferItem::of(&unlock) else { continue };
                if unended_entitlement(db, place, contact_id, Target::Item(&item.id), false).await?.is_some() {
                    continue;
                }
                let made = insert_entitlement(
                    db,
                    place,
                    ctx.now(),
                    NewEntitlement {
                        contact_id: contact_id.to_owned(),
                        offer_id: None,
                        item: Some(item),
                        source: "level".to_owned(),
                        source_ref: Some(format!("level:{level_number}")),
                        plan_id: None,
                        granted_by: actor(ctx),
                        starts_at: ctx.now(),
                        ends_at: None,
                        surfaces: None,
                    },
                )
                .await?;
                log_entitlement(ctx, None, &made);
            }
            if group_ids.is_none() {
                group_ids = Some(groups_of(db, place, contact_id, ctx.now()).await?);
            }
            event(ctx, LEVEL_REACHED, Some(("contact", contact_id)), json!({ "contactId": contact_id, "level": level_number, "groupIds": group_ids }));
            award_by_rule(ctx, db, place, contact_id, Moment::Level(level_number)).await?;
        }
        Ok(())
    })
}

pub fn badge_rule() -> Schema {
    z::discriminated_union(
        "on",
        vec![
            z::object([("on", z::literal("course-completed")), ("courseId", z::uuid().nullable().default(Value::Null))]),
            z::object([("on", z::literal("level")), ("level", z::number().int().min(2).max(100))]),
            z::object([("on", z::literal("group-joined")), ("communityId", z::uuid().nullable().default(Value::Null))]),
        ],
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct AwardRow {
    pub id: String,
    pub badge_id: String,
    pub contact_id: String,
    pub source: String,
    pub awarded_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub version: i64,
}

impl AwardRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            badge_id: row.string("badge_id"),
            contact_id: row.string("contact_id"),
            source: row.string("source"),
            awarded_at: ms_of(row, "awarded_at"),
            expires_at: row.ms("expires_at"),
            revoked_at: row.ms("revoked_at"),
            version: big(row, "version"),
        }
    }
}

const AWARD_COLUMNS: &str = "a.id, a.badge_id, a.contact_id, a.source, a.awarded_at, a.expires_at, a.revoked_at, a.version";

pub async fn held_award(db: &Db, place: &Place, badge_id: &str, contact_id: &str, lock: bool) -> Result<Option<AwardRow>, Error> {
    let sql = format!(
        "SELECT {AWARD_COLUMNS} FROM membership_badge_awards a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.badge_id = $3 AND a.contact_id = $4 AND a.revoked_at IS NULL {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(badge_id), text(contact_id)]).await?.map(|r| AwardRow::from_row(&r)))
}

pub async fn awards_of(db: &Db, place: &Place, contact_ids: &[String], at_ms: i64) -> Result<Vec<AwardRow>, Error> {
    if contact_ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {AWARD_COLUMNS} FROM membership_badge_awards a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.contact_id = ANY ($3::uuid[]) AND a.revoked_at IS NULL AND (a.expires_at IS NULL OR a.expires_at > $4)"
    );
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(contact_ids), at(at_ms)]).await?.iter().map(AwardRow::from_row).collect())
}

fn award_state(a: &AwardRow) -> Value {
    json!({ "badgeId": a.badge_id, "contactId": a.contact_id, "source": a.source, "awardedAt": iso(a.awarded_at), "expiresAt": iso_value(a.expires_at), "revokedAt": iso_value(a.revoked_at) })
}

pub fn log_award(ctx: &Ctx, before: Option<&AwardRow>, after: &AwardRow) {
    ctx.activity.change(ChangeLine::new(BADGE_AWARD_LINE, after.id.clone(), before.map(|b| json_object(&award_state(b))), Some(json_object(&award_state(after))), before.map(|b| b.version), after.version));
}

pub struct AwardUndo;

#[async_trait]
impl RecordUndoTarget for AwardUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_badge_awards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let revoked = if s.is_null() { Param::from(iso(0)) } else { Param::from(s.get("revokedAt").and_then(Value::as_str)) };
        let row = one(
            db,
            "UPDATE membership_badge_awards SET revoked_at = $4::timestamptz, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), revoked],
        )
        .await?
        .ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

pub async fn insert_award(ctx: &Ctx, db: &Db, place: &Place, badge: &ObjectRow, contact_id: &str, source: &str) -> Result<AwardRow, Error> {
    let now = ctx.now();
    let days = badge.data.get("expiresDays").and_then(Value::as_f64);
    let sql = format!(
        "INSERT INTO membership_badge_awards AS a (sub_account_id, account_id, id, badge_id, contact_id, source, awarded_by, awarded_at, expires_at)\n     VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9) RETURNING {AWARD_COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(new_id()),
            text(&badge.id),
            text(contact_id),
            text(source),
            Param::json(&actor(ctx)),
            at(now),
            at_opt(days.map(|d| now + (d * 86_400_000.0) as i64)),
        ],
    )
    .await?
    .map(|r| AwardRow::from_row(&r))
    .ok_or_else(|| Error::other("a badge award came back empty"))?;
    log_award(ctx, None, &row);
    event(ctx, BADGE_AWARDED, Some(("contact", contact_id)), json!({ "contactId": contact_id, "badgeId": badge.id, "awardId": row.id, "source": source }));
    Ok(row)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Moment {
    CourseCompleted(String),
    Level(i64),
    GroupJoined(String),
}

impl Moment {
    fn on(&self) -> &'static str {
        match self {
            Self::CourseCompleted(_) => "course-completed",
            Self::Level(_) => "level",
            Self::GroupJoined(_) => "group-joined",
        }
    }
}

fn names_other(rule: &Value, key: &str, id: &str) -> bool {
    match rule.get(key) {
        Some(Value::Null) => false,
        Some(Value::String(s)) => s != id,
        _ => true,
    }
}

pub fn award_by_rule<'a>(ctx: &'a Ctx, db: &'a Db, place: &'a Place, contact_id: &'a str, moment: Moment) -> BoxFuture<'a, Result<(), Error>> {
    Box::pin(async move {
        let badges = list_objects(db, place, "badge", ListOptions::default()).await?;
        for badge in &badges {
            let rule = badge.data.get("rule").cloned().unwrap_or(Value::Null);
            if !madops_base::js::truthy(&rule) || rule.get("on").and_then(Value::as_str) != Some(moment.on()) {
                continue;
            }
            match &moment {
                Moment::CourseCompleted(course_id) if names_other(&rule, "courseId", course_id) => continue,
                Moment::Level(level) if rule.get("level").and_then(Value::as_f64) != Some(*level as f64) => continue,
                Moment::GroupJoined(community_id) if names_other(&rule, "communityId", community_id) => continue,
                _ => {}
            }
            if held_award(db, place, &badge.id, contact_id, false).await?.is_some() {
                continue;
            }
            insert_award(ctx, db, place, badge, contact_id, "rule").await?;
        }
        Ok(())
    })
}
