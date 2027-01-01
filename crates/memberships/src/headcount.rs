// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::{Ctx, kept};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, place_of, rows, text};
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::reporting::{FactOf, FactSource, Measure, MetricDefinition, MetricSource, MetricUnit, Projection};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::access::held_now;
use crate::openings::EVERY_MS;
use crate::store::member_data;
use crate::util::{at, event, ms_of, str_of, string_of, strings_of};

pub const WORKER: &str = "memberships.headcount";
const COUNT: &str = "memberships.members.count";
const COUNTED: &str = "memberships.members.counted";
const FACT: &str = "member";
const BATCH: usize = 500;
const EACH_PASS: i64 = 20_000;

const WAITING: &str = concat!(
    "
  WITH waiting AS MATERIALIZED (
  SELECT m.account_id, m.sub_account_id, m.contact_id
    FROM membership_members m
    LEFT JOIN (SELECT e.contact_id FROM membership_entitlements e
                 LEFT JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id
                WHERE ",
    held_now!(),
    "
               UNION
               SELECT g.contact_id FROM membership_group_members g
                 JOIN membership_objects x ON x.sub_account_id = g.sub_account_id AND x.account_id = g.account_id AND x.id = g.community_id AND x.deleted_at IS NULL
                WHERE g.status = 'active') h ON h.contact_id = m.contact_id
    LEFT JOIN records gone ON gone.sub_account_id = m.sub_account_id AND gone.account_id = m.account_id AND gone.id = m.contact_id AND gone.kind = 'contact' AND gone.deleted_at IS NOT NULL
   WHERE m.spells IS NULL OR coalesce(m.spells -> -1 -> 'leftAt' = 'null'::jsonb, false) <> (m.status IN ('invited', 'active') AND h.contact_id IS NOT NULL AND gone.id IS NULL))
  SELECT w.* FROM waiting w
    JOIN (SELECT DISTINCT account_id, sub_account_id FROM waiting) p ON p.account_id = w.account_id AND p.sub_account_id = w.sub_account_id AND engine.place_frozen(p.account_id, p.sub_account_id) IS NULL
   LIMIT $2"
);

const HELD: &str = "
  SELECT h.contact_id, h.starts_at, stop.at AS stops_at, stop.reason
    FROM (SELECT e.contact_id, e.starts_at, e.ended_at, CASE e.ended_reason WHEN 'revoked' THEN 'removed' WHEN 'deleted' THEN 'left' ELSE e.ended_reason END AS ended_reason,
                 e.ends_at, paid.through, CASE WHEN NOT paid.through THEN o.deleted_at END AS closed_at
            FROM membership_entitlements e
            LEFT JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id
           CROSS JOIN LATERAL (SELECT coalesce(e.ends_at = (e.surfaces ->> 'paidUntil')::timestamptz, false) AS through) paid
           WHERE e.sub_account_id = $2 AND e.account_id = $3 AND e.contact_id = ANY ($4::uuid[])
          UNION ALL
          SELECT g.contact_id, coalesce(g.joined_at, g.created_at), CASE WHEN g.status <> 'active' THEN g.left_at END, CASE g.status WHEN 'banned' THEN 'removed' ELSE 'left' END, NULL, false, x.deleted_at
            FROM membership_group_members g
            JOIN membership_objects x ON x.sub_account_id = g.sub_account_id AND x.account_id = g.account_id AND x.id = g.community_id
           WHERE g.sub_account_id = $2 AND g.account_id = $3 AND g.contact_id = ANY ($4::uuid[]) AND g.status IN ('active', 'left', 'banned')) h
    JOIN membership_members m ON m.sub_account_id = $2 AND m.account_id = $3 AND m.contact_id = h.contact_id
    JOIN records c ON c.sub_account_id = $2 AND c.account_id = $3 AND c.id = h.contact_id
    LEFT JOIN LATERAL (
      SELECT v.at, v.reason
        FROM (VALUES (h.ended_at, h.ended_reason), (h.ends_at, CASE WHEN h.through THEN 'cancelled' ELSE 'expired' END), (h.closed_at, 'removed'),
                     (CASE WHEN m.status IN ('removed', 'deleted') THEN coalesce(m.removed_at, m.updated_at) END, 'removed'), (c.deleted_at, 'removed')) AS v(at, reason)
       WHERE v.at <= $1::timestamptz ORDER BY v.at LIMIT 1) stop ON true
   WHERE h.starts_at <= $1::timestamptz AND (stop.at IS NULL OR stop.at > h.starts_at)
   ORDER BY h.contact_id, h.starts_at";

#[derive(Clone, Debug, PartialEq)]
struct Spell {
    from: i64,
    to: Option<i64>,
    reason: Option<String>,
}

impl Spell {
    fn of(row: &Row) -> Self {
        Self { from: ms_of(row, "starts_at"), to: row.ms("stops_at"), reason: row.str("reason") }
    }

    fn read(value: &Value) -> Option<Self> {
        let ms = |key| str_of(value, key).and_then(madops_base::js::date_parse);
        Some(Self { from: ms("joinedAt")?, to: ms("leftAt"), reason: str_of(value, "reason").map(str::to_owned) })
    }

    fn to_json(&self) -> Value {
        json!({ "joinedAt": crate::util::iso(self.from), "leftAt": crate::util::iso_value(self.to), "reason": self.reason })
    }

    fn reaches(&self, from: i64) -> bool {
        self.to.is_none_or(|to| from <= to + EVERY_MS as i64)
    }

    fn longest(self, other: Self) -> Self {
        let end = |s: &Self| s.to.unwrap_or(i64::MAX);
        let from = self.from;
        Self { from, ..if end(&other) > end(&self) { other } else { self } }
    }
}

fn spells_of(counted: Option<Vec<Spell>>, held: Vec<Spell>, now: i64) -> (Vec<Spell>, usize) {
    let Some(mut spells) = counted else {
        let mut spells: Vec<Spell> = Vec::new();
        for next in held {
            match spells.pop() {
                Some(last) if last.reaches(next.from) => spells.push(last.longest(next)),
                last => spells.extend(last.into_iter().chain([next])),
            }
        }
        return (spells, 0);
    };
    let open = held.iter().find(|h| h.to.is_none());
    match (spells.pop(), open) {
        (Some(last), None) if last.to.is_none() => {
            let ended = held.into_iter().filter(|h| h.to.is_some_and(|to| to > last.from)).max_by_key(|h| h.to);
            spells.push(Spell { from: last.from, ..ended.unwrap_or(Spell { from: 0, to: Some(now), reason: None }) });
        }
        (Some(last), Some(open)) if last.reaches(open.from) => spells.push(Spell { from: last.from, ..open.clone() }),
        (last, open) => spells.extend(last.into_iter().chain(open.cloned())),
    }
    let right = spells.len().saturating_sub(1);
    (spells, right)
}

async fn count(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let ids = Param::array(&strings_of(&input, "contactIds"));
    let members = rows(
        db,
        "SELECT contact_id, spells FROM membership_members WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY ($3::uuid[]) ORDER BY contact_id FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), ids.clone()],
    )
    .await?;
    let mut held: BTreeMap<String, Vec<Spell>> = BTreeMap::new();
    for row in rows(db, HELD, &[at(now), text(&place.sub_account_id), text(&place.account_id), ids]).await? {
        held.entry(row.string("contact_id")).or_default().push(Spell::of(&row));
    }
    let mut changes: Vec<Value> = Vec::new();
    let mut counted: Vec<Value> = Vec::new();
    for member in &members {
        let contact_id = member.string("contact_id");
        let before = member.value("spells").as_array().map(|list| list.iter().filter_map(Spell::read).collect::<Vec<_>>());
        let (spells, right) = spells_of(before.clone(), held.remove(&contact_id).unwrap_or_default(), now);
        for (i, spell) in spells.iter().enumerate().skip(right) {
            let mut change = |way: &str, at_ms: i64, gone: bool| {
                changes.push(json!({ "id": format!("{contact_id}:{}:{way}", spell.from), "contactId": contact_id, "way": way, "at": crate::util::iso(at_ms), "reason": spell.reason, "gone": gone }));
            };
            if before.as_ref().is_none_or(|b| i >= b.len()) {
                change("joined", spell.from, false);
            }
            match (spell.to, before.as_ref().and_then(|b| b.get(i)).and_then(|b| b.to)) {
                (Some(to), was) if was != Some(to) => change("left", to, false),
                (None, Some(was)) => change("left", was, true),
                _ => {}
            }
        }
        counted.push(json!({ "id": contact_id, "spells": spells.iter().map(Spell::to_json).collect::<Vec<_>>() }));
    }
    rows(
        db,
        "UPDATE membership_members m SET spells = n.spells FROM jsonb_to_recordset($3::jsonb) AS n(id uuid, spells jsonb) WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = n.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(counted))],
    )
    .await?;
    let out = json!({ "counted": members.len() });
    if changes.is_empty() {
        return Ok(kept(&ctx, out));
    }
    event(&ctx, COUNTED, None, json!({ "changes": changes }));
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: COUNT,
        title: "Count who joined and who left",
        description: "The platform's own job: notes when a person became a member and when the last of what they held ended.",
        input: z::object([("contactIds", z::array(ID.clone()).min(1).max(BATCH))]),
        output: z::object([("counted", z::number().int())]),
        tables: vec!["membership_members", "membership_entitlements", "membership_group_members", "membership_objects", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It only tells Reporting who is a member; nobody's access changes."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: "memberships", action: RoleAction::View },
        copy: member_data(),
        examples: vec![json!({ "contactIds": [EXAMPLE_ID] })],
        handler: handler(count),
        ..Tool::default()
    }]
}

pub async fn follow(platform: Platform) -> Result<(), Error> {
    let now = at(platform.now());
    let waiting = platform.database.system(|db| async move { Ok(db.query(WAITING, &[now, Param::from(EACH_PASS)]).await?) }).await?;
    let mut places: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for row in waiting {
        places.entry((row.string("account_id"), row.string("sub_account_id"))).or_default().push(row.string("contact_id"));
    }
    for ((account_id, place), contacts) in places {
        for some in contacts.chunks(BATCH) {
            let tenant = TenantContext::new(account_id.clone(), Some(place.clone()), Principal::new(PrincipalKind::System, WORKER), 1);
            let mut call = CallOptions::new(tenant, Surface::Workflow);
            call.operation_id = Some(json!(format!("{WORKER}-{}", new_id())));
            if let Err(error) = platform.runtime().run(COUNT, json!({ "contactIds": some }), call).await.into_result() {
                report_error(WORKER, &format!("{COUNT} in {place}: {}: {}", error.code.as_str(), error.message));
                break;
            }
        }
    }
    Ok(())
}

fn change(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let d = Value::Object(d.clone());
    let joined = str_of(&d, "way")? == "joined";
    let mut dims = BTreeMap::from([("way".to_owned(), d["way"].clone()), ("change".to_owned(), json!(if joined { 1 } else { -1 }))]);
    if !joined {
        dims.insert("reason".to_owned(), d["reason"].clone());
    }
    Some(FactOf { id: string_of(&d, "id"), at: Some(string_of(&d, "at")), contact_id: Some(Some(string_of(&d, "contactId"))), dims: Some(dims), deleted: Some(d["gone"] == json!(true)), ..FactOf::default() })
}

fn metric(key: &str, name: &str, measure: Measure, way: Option<&str>, breakdowns: &[&str]) -> MetricDefinition {
    let fields: Vec<String> = breakdowns.iter().map(|f| (*f).to_owned()).collect();
    MetricDefinition {
        key: key.into(),
        name: name.into(),
        module: "memberships".into(),
        views: None,
        unit: MetricUnit::Count,
        exact: true,
        rise_is_good: way != Some("left"),
        breakdowns: fields.clone(),
        filters: fields,
        date_by: vec!["day".into()],
        values: None,
        breakdown_names: None,
        none_names: None,
        refs: None,
        source_model: None,
        source: MetricSource::Facts(FactSource {
            fact: FACT.into(),
            measure,
            running: way.is_none(),
            site_totals: false,
            filter_where: way.map(|w| BTreeMap::from([("way".to_owned(), json!(w))])),
            contact_fields: None,
            latest: None,
            record: None,
            ads: false,
        }),
        projections: None,
        gaps: None,
    }
}

pub fn metrics() -> Vec<MetricDefinition> {
    let mut members = metric("memberships.members", "Members", Measure::Sum("change".into()), None, &[]);
    members.projections = Some(vec![Projection { event: COUNTED.into(), fact: FACT.into(), each: Some("changes".into()), project: Arc::new(change) }]);
    vec![members, metric("memberships.joined", "Members joined", Measure::Count, Some("joined"), &[]), metric("memberships.left", "Members left", Measure::Count, Some("left"), &["reason"])]
}
