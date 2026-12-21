// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::schemas::ID;
use madops_base::record::{Place, db_of, invalid, place_of, record_tool};
use madops_base::shared::wall_clock::{add_days, date_of, is_local_date, start_of_day};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::zone_here;
use crate::marketing::email_campaigns::read;
use crate::objects::{field, js_number_value, rows_of, str_list, text};

pub const STATS_READ: &str = "email-logs.stats";
pub const KINDS: [&str; 5] = ["campaign", "ab-test", "rss", "workflow", "bulk"];
const MAX_DAYS: i64 = 366;
const TOP: usize = 10;

const COUNT_KEYS: [&str; 18] = [
    "emails", "sent", "delivered", "opened", "opens", "clicked", "clicks", "bounced", "hardBounces", "softBounces", "unsubscribed", "complained", "machineOpens", "machineClicks", "openTracked", "clickTracked",
    "deliveredOpenTracked", "deliveredClickTracked",
];

const MEASURES: [&str; 21] = [
    "emails", "sent", "delivered", "opened", "opens", "clicked", "clicks", "bounced", "hardBounces", "softBounces", "unsubscribed", "complained", "machineOpens", "machineClicks", "deliveryRate", "openRate", "clickRate",
    "clickToOpenRate", "bounceRate", "unsubscribeRate", "complaintRate",
];

#[derive(Clone, Default)]
struct Counts(HashMap<&'static str, f64>);

impl Counts {
    fn get(&self, key: &str) -> f64 {
        self.0.get(key).copied().unwrap_or(0.0)
    }

    fn add(&mut self, day: &Value) {
        for k in COUNT_KEYS {
            let from = day.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN);
            *self.0.entry(k).or_insert(0.0) += from;
        }
    }
}

fn sum<'a>(list: impl Iterator<Item = &'a Value>) -> Counts {
    let mut c = Counts(COUNT_KEYS.iter().map(|k| (*k, 0.0)).collect());
    for d in list {
        c.add(d);
    }
    c
}

fn round_to_4(x: f64) -> f64 {
    (x * 10_000.0 + 0.5).floor() / 10_000.0 + 0.0
}

fn ratio(part: f64, whole: f64) -> Option<f64> {
    if whole == 0.0 { None } else { Some(round_to_4(part / whole)) }
}

fn measures_of(c: &Counts) -> Vec<(&'static str, Option<f64>)> {
    let opens = c.get("openTracked") > 0.0 || c.get("emails") == 0.0;
    let clicks = c.get("clickTracked") > 0.0 || c.get("emails") == 0.0;
    let when = |on: bool, v: f64| if on { Some(v) } else { None };
    vec![
        ("emails", Some(c.get("emails"))),
        ("sent", Some(c.get("sent"))),
        ("delivered", Some(c.get("delivered"))),
        ("opened", when(opens, c.get("opened"))),
        ("opens", when(opens, c.get("opens"))),
        ("clicked", when(clicks, c.get("clicked"))),
        ("clicks", when(clicks, c.get("clicks"))),
        ("bounced", Some(c.get("bounced"))),
        ("hardBounces", Some(c.get("hardBounces"))),
        ("softBounces", Some(c.get("softBounces"))),
        ("unsubscribed", Some(c.get("unsubscribed"))),
        ("complained", Some(c.get("complained"))),
        ("machineOpens", Some(c.get("machineOpens"))),
        ("machineClicks", Some(c.get("machineClicks"))),
        ("deliveryRate", ratio(c.get("delivered"), c.get("sent"))),
        ("openRate", if opens { ratio(c.get("opened"), c.get("deliveredOpenTracked")) } else { None }),
        ("clickRate", if clicks { ratio(c.get("clicked"), c.get("deliveredClickTracked")) } else { None }),
        ("clickToOpenRate", if opens && clicks { ratio(c.get("clicked"), c.get("opened")) } else { None }),
        ("bounceRate", ratio(c.get("bounced"), c.get("sent"))),
        ("unsubscribeRate", ratio(c.get("unsubscribed"), c.get("delivered"))),
        ("complaintRate", ratio(c.get("complained"), c.get("delivered"))),
    ]
}

fn m(measures: &[(&'static str, Option<f64>)], key: &str) -> Option<f64> {
    measures.iter().find(|(k, _)| *k == key).and_then(|(_, v)| *v)
}

fn num(v: Option<f64>) -> Value {
    v.map_or(Value::Null, js_number_value)
}

fn change(value: Option<f64>, previous: Option<f64>) -> Option<f64> {
    match (value, previous) {
        (Some(v), Some(p)) if p != 0.0 => Some(round_to_4((v - p) / p)),
        _ => None,
    }
}

#[derive(Clone)]
struct Owner {
    id: String,
    kind: &'static str,
    name: String,
    deleted: bool,
}

fn day_count(first: &str, last: &str) -> i64 {
    let at = |d: &str| madops_base::js::date_parse(&format!("{d}T00:00:00Z")).unwrap_or(0);
    ((at(last) - at(first)) as f64 / 86_400_000.0 + 0.5).floor() as i64 + 1
}

async fn owners_of(db: &Db, place: &Place, job_ids: &[String]) -> Result<HashMap<String, Owner>, Error> {
    let mut out = HashMap::new();
    if job_ids.is_empty() {
        return Ok(out);
    }
    let params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(job_ids)];
    let campaigns = rows_of(
        &db.query(
            "SELECT c.id, c.name, c.deleted_at IS NOT NULL AS deleted, c.bulk_job_ids AS jobs,
            EXISTS (SELECT 1 FROM email_ab_tests t WHERE t.sub_account_id = c.sub_account_id AND t.account_id = c.account_id AND t.campaign_id = c.id AND t.job_a = ANY (c.bulk_job_ids)) AS ab
       FROM campaigns c
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.type = 'email' AND c.bulk_job_ids && $3::uuid[]",
            &params,
        )
        .await?,
    );
    let feeds = rows_of(
        &db.query(
            "SELECT r.id, r.name, r.deleted_at IS NOT NULL AS deleted, r.bulk_job_ids AS jobs
       FROM email_rss_campaigns r
      WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.bulk_job_ids && $3::uuid[]",
            &params,
        )
        .await?,
    );
    for c in &campaigns {
        let owner = Owner {
            id: text(field(c, "id")),
            kind: if field(c, "ab").as_bool() == Some(true) { "ab-test" } else { "campaign" },
            name: text(field(c, "name")),
            deleted: field(c, "deleted").as_bool() == Some(true),
        };
        for job in str_list(field(c, "jobs")) {
            out.insert(job, owner.clone());
        }
    }
    for r in &feeds {
        let owner = Owner { id: text(field(r, "id")), kind: "rss", name: text(field(r, "name")), deleted: field(r, "deleted").as_bool() == Some(true) };
        for job in str_list(field(r, "jobs")) {
            out.insert(job, owner.clone());
        }
    }
    Ok(out)
}

async fn statistics_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let zone = zone_here(&ctx).await?;
    let (first, last): (String, String);
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if from.is_some() || to.is_some() {
        if input.get("preset").is_some() {
            return Err(invalid("preset", "Give a preset or from and to, not both.").into());
        }
        let Some(from) = from.filter(|f| is_local_date(f)) else { return Err(invalid("from", "Give the first day as YYYY-MM-DD.").into()) };
        let Some(to) = to.filter(|t| is_local_date(t)) else { return Err(invalid("to", "Give the last day as YYYY-MM-DD.").into()) };
        if to < from {
            return Err(invalid("to", format!("The period ends ({to}) before it starts ({from}).")).into());
        }
        first = from.to_owned();
        last = to.to_owned();
    } else {
        let today = date_of(ctx.now(), &zone).into_string();
        let days = match input.get("preset").and_then(Value::as_str) {
            Some("last-7-days") => 7,
            Some("last-90-days") => 90,
            _ => 30,
        };
        first = add_days(&today, 1 - days).into_string();
        last = today;
    }
    let length = day_count(&first, &last);
    if length > MAX_DAYS {
        return Err(invalid("to", format!("A period covers at most {MAX_DAYS} days.")).into());
    }
    let before_from = add_days(&first, -length).into_string();
    let before_to = add_days(&first, -1).into_string();
    let got = read(
        &ctx,
        STATS_READ,
        json!({
            "from": madops_base::json::iso_ms(start_of_day(&before_from, &zone)),
            "to": madops_base::json::iso_ms(start_of_day(&add_days(&last, 1), &zone)),
            "timeZone": zone,
        }),
    )
    .await?;
    let days = got["days"].as_array().map(Vec::as_slice).unwrap_or_default();
    let job_ids: Vec<String> = days.iter().filter_map(|d| d["bulkJobId"].as_str()).collect::<IndexSet<_>>().into_iter().map(str::to_owned).collect();
    let owners = owners_of(db, &place, &job_ids).await?;
    let kind_of = |d: &Value| -> &'static str {
        match d["bulkJobId"].as_str() {
            None => "workflow",
            Some(job) => owners.get(job).map_or("bulk", |o| o.kind),
        }
    };
    let date_of_day = |d: &Value| text(&d["date"]);
    let now: Vec<&Value> = days.iter().filter(|d| date_of_day(d).as_str() >= first.as_str() && date_of_day(d).as_str() <= last.as_str()).collect();
    let then: Vec<&Value> = days.iter().filter(|d| date_of_day(d).as_str() >= before_from.as_str() && date_of_day(d).as_str() <= before_to.as_str()).collect();
    let wanted = input.get("kind").and_then(Value::as_str);
    let matches = |d: &&Value| wanted.is_none_or(|k| kind_of(d) == k);
    let now_narrow: Vec<_> = now.iter().copied().filter(matches).collect();
    let then_narrow: Vec<_> = then.into_iter().filter(matches).collect();
    let counted = sum(now_narrow.iter().copied());
    let current = measures_of(&counted);
    let previous = measures_of(&sum(then_narrow.iter().copied()));
    let mut totals = Map::new();
    for key in MEASURES {
        let (v, p) = (m(&current, key), m(&previous, key));
        totals.insert(key.into(), json!({ "value": num(v), "previous": num(p), "change": num(change(v, p)) }));
    }
    let kinds: Vec<Value> = KINDS
        .iter()
        .map(|kind| {
            let ms = measures_of(&sum(now.iter().copied().filter(|d| kind_of(d) == *kind)));
            json!({
                "kind": kind,
                "sent": num(m(&ms, "sent").or(Some(0.0))),
                "delivered": num(m(&ms, "delivered").or(Some(0.0))),
                "opened": num(m(&ms, "opened")),
                "clicked": num(m(&ms, "clicked")),
                "bounced": num(m(&ms, "bounced").or(Some(0.0))),
                "unsubscribed": num(m(&ms, "unsubscribed").or(Some(0.0))),
                "complained": num(m(&ms, "complained").or(Some(0.0))),
            })
        })
        .collect();
    let series = |from: &str, count: i64, list: &[&Value]| -> Vec<Value> {
        (0..count)
            .map(|i| {
                let date = add_days(from, i).into_string();
                let ms = measures_of(&sum(list.iter().copied().filter(|d| text(&d["date"]) == date)));
                json!({
                    "date": date,
                    "sent": num(m(&ms, "sent").or(Some(0.0))),
                    "delivered": num(m(&ms, "delivered").or(Some(0.0))),
                    "opened": num(m(&ms, "opened")),
                    "clicked": num(m(&ms, "clicked")),
                    "openRate": num(m(&ms, "openRate")),
                    "clickRate": num(m(&ms, "clickRate")),
                })
            })
            .collect()
    };
    let mut by_owner: IndexMap<&str, (&Owner, Counts)> = IndexMap::new();
    for d in &now_narrow {
        let Some(owner) = d["bulkJobId"].as_str().and_then(|job| owners.get(job)) else { continue };
        if owner.deleted {
            continue;
        }
        let (_, counts) = by_owner.entry(&owner.id).or_insert_with(|| (owner, Counts::default()));
        counts.add(d);
    }
    let mut ranked: Vec<(&Owner, Counts)> = by_owner.into_values().filter(|(_, c)| c.get("sent") > 0.0).collect();
    ranked.sort_by(|(ao, a), (bo, b)| {
        let by = |key: &str| b.get(key) - a.get(key);
        for key in ["clicked", "opened", "delivered"] {
            let d = by(key);
            if d != 0.0 && !d.is_nan() {
                return if d < 0.0 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater };
            }
        }
        madops_base::collate::locale_compare(&ao.name, &bo.name)
    });
    let top: Vec<Value> = ranked
        .into_iter()
        .take(TOP)
        .map(|(owner, counts)| {
            let ms = measures_of(&counts);
            json!({
                "id": owner.id,
                "kind": owner.kind,
                "name": owner.name,
                "sent": js_number_value(counts.get("sent")),
                "delivered": js_number_value(counts.get("delivered")),
                "opened": num(m(&ms, "opened")),
                "clicked": num(m(&ms, "clicked")),
                "clicks": num(m(&ms, "clicks")),
                "openRate": num(m(&ms, "openRate")),
                "clickRate": num(m(&ms, "clickRate")),
            })
        })
        .collect();
    Ok(json!({
        "timeZone": zone,
        "period": { "from": first, "to": last },
        "previous": { "from": before_from, "to": before_to },
        "kind": wanted,
        "totals": totals,
        "kinds": kinds,
        "days": series(&first, length, &now_narrow),
        "previousDays": series(&before_from, length, &then_narrow),
        "top": top,
        "expired": got["expired"],
        "notTracked": { "opens": js_number_value(counted.get("delivered") - counted.get("deliveredOpenTracked")), "clicks": js_number_value(counted.get("delivered") - counted.get("deliveredClickTracked")) },
    }))
}

pub fn email_stats_tools() -> Vec<Tool> {
    vec![
        // email-campaigns.statistics.get
        record_tool(Tool {
            name: "email-campaigns.statistics.get",
            title: "Read email Campaigns' statistics",
            description: "What the email sent to many came to over a period (preset last-7-days, last-30-days or last-90-days, or from and to as local days, inclusive, in the Sub-account's zone), each figure with the period of the same length before it and the change: emails made for the recipients (emails: whether each went or not, cancelled ones too), emails sent, delivered, opened and clicked by people (unique: each email once; opens and clicks: every one), bounced (hard and soft apart), unsubscribed and complained, with rates of the delivered (delivery and bounce rates of the sent; open and click rates of those delivered with open and click tracking on, notTracked counting the rest); by kind (one-off Campaign, A/B test, RSS email Campaign, workflow emails, bulk send from a list); open and click rates by day; and the 10 Campaigns most clicked. kind narrows the totals, days and top Campaigns to one kind. Opens and clicks by machines (scanners, Apple's privacy proxy) count apart, and only emails to Contacts you may see count. Opens and clicks are null where none was tracked. A Campaign in the trash still counts, but is not listed.",
            input: z::object([("preset", z::enumeration(&["last-7-days", "last-30-days", "last-90-days"]).optional()), ("from", z::string().optional().describe("The first local day (YYYY-MM-DD), with to.")), ("to", z::string().optional().describe("The last local day (YYYY-MM-DD), inclusive.")), ("kind", z::enumeration(&["campaign", "ab-test", "rss", "workflow", "bulk"]).optional())]),
            output: z::object([("timeZone", z::string()), ("period", z::object([("from", z::string()), ("to", z::string())]).describe("The local days counted, both inclusive.")), ("previous", z::object([("from", z::string()), ("to", z::string())])), ("kind", z::enumeration(&["campaign", "ab-test", "rss", "workflow", "bulk"]).nullable()), ("totals", z::record(z::enumeration(&["emails", "sent", "delivered", "opened", "opens", "clicked", "clicks", "bounced", "hardBounces", "softBounces", "unsubscribed", "complained", "machineOpens", "machineClicks", "deliveryRate", "openRate", "clickRate", "clickToOpenRate", "bounceRate", "unsubscribeRate", "complaintRate"]), z::object([("value", z::number().nullable()), ("previous", z::number().nullable()), ("change", z::number().nullable().describe("(value − previous) ÷ previous; null when the period before had none or either is not known."))]))), ("kinds", z::array(z::object([("kind", z::enumeration(&["campaign", "ab-test", "rss", "workflow", "bulk"])), ("sent", z::number().int()), ("delivered", z::number().int()), ("opened", z::number().int().nullable()), ("clicked", z::number().int().nullable()), ("bounced", z::number().int()), ("unsubscribed", z::number().int()), ("complained", z::number().int())])).describe("This period by kind, every kind (whatever kind narrows to).")), ("days", z::array(z::object([("date", z::string()), ("sent", z::number().int()), ("delivered", z::number().int()), ("opened", z::number().int().nullable()), ("clicked", z::number().int().nullable()), ("openRate", z::number().nullable()), ("clickRate", z::number().nullable())])).describe("Every day of the period, in order.")), ("previousDays", z::array(z::object([("date", z::string()), ("sent", z::number().int()), ("delivered", z::number().int()), ("opened", z::number().int().nullable()), ("clicked", z::number().int().nullable()), ("openRate", z::number().nullable()), ("clickRate", z::number().nullable())])).describe("Every day of the period before, in order.")), ("top", z::array(z::object([("id", ID.clone()), ("kind", z::enumeration(&["campaign", "ab-test", "rss"])), ("name", z::string()), ("sent", z::number().int()), ("delivered", z::number().int()), ("opened", z::number().int().nullable()), ("clicked", z::number().int().nullable()), ("clicks", z::number().int().nullable()), ("openRate", z::number().nullable()), ("clickRate", z::number().nullable())])).describe("The Campaigns most clicked this period (then most opened, then most delivered), at most 10.")), ("expired", z::boolean().describe("Some emails’ events are past the keeping time, so total opens and clicks are short.")), ("notTracked", z::object([("opens", z::number().int()), ("clicks", z::number().int())]).describe("Emails delivered this period (of kind, when given) with open (click) tracking off: left out of the open (click) rate, so say \"opens not tracked for N emails\" beside it."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Reads what was sent; holds nothing to copy.") },
            examples: vec![json!({ "preset": "last-30-days" }), json!({ "from": "2026-10-01", "to": "2026-10-31", "kind": "campaign" })],
            includes: vec!["email-logs.stats", "settings.get"],
            handler: handler(statistics_get),
            ..Tool::default()
        }),
    ]
}
