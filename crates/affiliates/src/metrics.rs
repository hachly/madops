// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::seams::declared::reporting::{FactOf, FactSource, Measure, MetricDefinition, MetricSource, MetricUnit, Projection};
use serde_json::{Map, Value, json};

fn str_of(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn num_of(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn opt(v: Option<String>) -> Value {
    v.map_or(Value::Null, Value::String)
}

fn number(v: Option<f64>) -> Value {
    v.map_or(Value::Null, madops_base::z::number_value)
}

struct Who {
    contact_id: Option<String>,
    affiliate_id: String,
    program_id: Option<String>,
}

impl Who {
    fn dims(&self, more: Vec<(&str, Value)>) -> Option<BTreeMap<String, Value>> {
        let mut out = BTreeMap::new();
        out.insert("affiliateId".to_owned(), json!(self.affiliate_id));
        out.insert("programId".to_owned(), opt(self.program_id.clone()));
        for (k, v) in more {
            out.insert(k.to_owned(), v);
        }
        Some(out)
    }
}

fn whose(d: &Map<String, Value>) -> Option<Who> {
    let affiliate_id = str_of(d.get("affiliateId"))?;
    Some(Who { contact_id: str_of(d.get("affiliateContactId")), affiliate_id, program_id: str_of(d.get("programId")) })
}

fn click(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("clickId"))?;
    let at = str_of(d.get("at"))?;
    let who = whose(d)?;
    Some(FactOf {
        id,
        at: Some(at),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![("via", opt(str_of(d.get("via"))))]),
        deleted: Some(d.get("counts") != Some(&Value::Bool(true))),
        ..FactOf::default()
    })
}

fn referral(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let customer = str_of(d.get("contactId"))?;
    let at = str_of(d.get("at"))?;
    let who = whose(d)?;
    Some(FactOf { id: format!("{}:{customer}", who.affiliate_id), at: Some(at), contact_id: Some(who.contact_id.clone()), dims: who.dims(vec![]), ..FactOf::default() })
}

fn level_is_one(d: &Map<String, Value>) -> bool {
    num_of(d.get("level")) == Some(1.0)
}

fn revenue(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("commissionId"))?;
    let at = str_of(d.get("earnedAt"))?;
    let who = whose(d)?;
    if !level_is_one(d) || d.get("saleKind").and_then(Value::as_str) == Some("sign-up") {
        return None;
    }
    Some(FactOf {
        id,
        at: Some(at),
        value: Some(num_of(d.get("saleMicros")).unwrap_or(0.0)),
        currency: Some(str_of(d.get("currency"))),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![("kind", json!(if d.get("saleKind").and_then(Value::as_str) == Some("refund-failed") { "refund" } else { "sale" }))]),
        ..FactOf::default()
    })
}

fn revenue_back(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("commissionId"))?;
    let at = str_of(d.get("at"))?;
    let who = whose(d)?;
    if !level_is_one(d) {
        return None;
    }
    Some(FactOf {
        id: format!("{id}:back:{at}"),
        at: Some(at),
        value: Some(num_of(d.get("saleMicros")).unwrap_or(0.0)),
        currency: Some(str_of(d.get("currency"))),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![("kind", json!("refund"))]),
        ..FactOf::default()
    })
}

fn commission(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("commissionId"))?;
    let at = str_of(d.get("earnedAt"))?;
    let who = whose(d)?;
    Some(FactOf {
        id,
        at: Some(at),
        value: Some(num_of(d.get("commissionMicros")).unwrap_or(0.0)),
        currency: Some(str_of(d.get("currency"))),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![("level", number(num_of(d.get("level")))), ("kind", json!("earned"))]),
        ..FactOf::default()
    })
}

fn commission_back(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("commissionId"))?;
    let at = str_of(d.get("at"))?;
    let who = whose(d)?;
    Some(FactOf {
        id: format!("{id}:back:{at}"),
        at: Some(at),
        value: Some(num_of(d.get("commissionMicros")).unwrap_or(0.0)),
        currency: Some(str_of(d.get("currency"))),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![("level", number(num_of(d.get("level")))), ("kind", json!("taken-back"))]),
        ..FactOf::default()
    })
}

fn paid(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let id = str_of(d.get("payoutId"))?;
    let at = str_of(d.get("paidAt"))?;
    let who = whose(d)?;
    Some(FactOf {
        id,
        at: Some(at),
        value: Some(num_of(d.get("amountMicros")).unwrap_or(0.0)),
        currency: Some(str_of(d.get("currency"))),
        contact_id: Some(who.contact_id.clone()),
        dims: who.dims(vec![]),
        ..FactOf::default()
    })
}

fn projection(event: &str, fact: &str, project: fn(&Map<String, Value>, &str) -> Option<FactOf>) -> Projection {
    Projection { event: event.into(), fact: fact.into(), each: None, project: Arc::new(project) }
}

const FIELDS: [&str; 2] = ["programId", "affiliateId"];

fn facts(fact: &str, measure: Measure, filter_where: Option<(&str, &str)>) -> MetricSource {
    MetricSource::Facts(FactSource {
        fact: fact.into(),
        measure,
        running: false,
        site_totals: false,
        filter_where: filter_where.map(|(k, v)| [(k.to_owned(), json!(v))].into_iter().collect()),
        contact_fields: None,
        latest: None,
        record: None,
        ads: false,
    })
}

fn metric(key: &str, name: &str, unit: MetricUnit, source: MetricSource, projections: Option<Vec<Projection>>) -> MetricDefinition {
    let fields: Vec<String> = FIELDS.iter().map(|f| (*f).to_owned()).collect();
    MetricDefinition {
        key: key.into(),
        name: name.into(),
        module: "marketing".into(),
        views: None,
        unit,
        exact: true,
        rise_is_good: true,
        breakdowns: fields.clone(),
        filters: fields,
        date_by: vec!["happenedAt".into()],
        values: None,
        breakdown_names: None,
        none_names: None,
        refs: None,
        source_model: None,
        source,
        projections,
        gaps: None,
    }
}

pub fn affiliate_metrics() -> Vec<MetricDefinition> {
    vec![
        metric("affiliates.clicks", "Affiliate link clicks", MetricUnit::Count, facts("affiliate-click", Measure::Count, None), Some(vec![projection("affiliates.link.clicked", "affiliate-click", click)])),
        metric(
            "affiliates.new-contacts",
            "Contacts referred by affiliates",
            MetricUnit::Count,
            facts("affiliate-referral", Measure::Count, None),
            Some(vec![projection("affiliates.referral.recorded", "affiliate-referral", referral)]),
        ),
        metric(
            "affiliates.sales",
            "Affiliate sales",
            MetricUnit::Count,
            facts("affiliate-revenue", Measure::Count, Some(("kind", "sale"))),
            Some(vec![projection("affiliates.commission.saved", "affiliate-revenue", revenue), projection("affiliates.commission.reversed", "affiliate-revenue", revenue_back)]),
        ),
        metric("affiliates.revenue", "Affiliate revenue", MetricUnit::Money, facts("affiliate-revenue", Measure::Sum("value".into()), None), None),
        metric(
            "affiliates.commissions-owed",
            "Affiliate commissions earned",
            MetricUnit::Money,
            facts("affiliate-commission", Measure::Sum("value".into()), None),
            Some(vec![projection("affiliates.commission.saved", "affiliate-commission", commission), projection("affiliates.commission.reversed", "affiliate-commission", commission_back)]),
        ),
        metric(
            "affiliates.commissions-paid",
            "Affiliate commissions paid",
            MetricUnit::Money,
            facts("affiliate-payout", Measure::Sum("value".into()), None),
            Some(vec![projection("affiliates.payout.paid", "affiliate-payout", paid)]),
        ),
    ]
}
