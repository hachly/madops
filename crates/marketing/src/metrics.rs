// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use madops_base::context::BusinessEventInput;
use madops_base::seams::declared::reporting::{
    FactOf, FactSource, FormulaOp, FormulaSource, Measure, MetricDefinition, MetricSource, MetricUnit, Projection,
};
use serde_json::{Map, Value, json};

use crate::objects::{Row, field, id_of, iso_or_null, number};

pub const REVIEW_SAVED: &str = "reputation.review.saved";
pub const REQUEST_SAVED: &str = "reputation.review-request.saved";
pub const FIGURES_EVENT: &str = "marketing.social-post.figures";
pub const COMPETITOR_READ: &str = "reputation.competitor.read";
pub const TESTIMONIAL_RECEIVED: &str = "reputation.video-testimonial.received";

fn str_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn num_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn opt_json(v: Option<String>) -> Value {
    v.map_or(Value::Null, Value::String)
}

fn event(type_: &str, data: Value) -> BusinessEventInput {
    BusinessEventInput::new(type_, data.as_object().cloned().unwrap_or_default())
}

fn js_number_value(n: f64) -> Value {
    madops_base::z::number_value(n)
}

pub fn competitor_read(row: &Row) -> BusinessEventInput {
    let rating = field(row, "rating");
    let reviews = match field(row, "review_count") {
        Value::Null => 0.0,
        other => number(other),
    };
    event(
        COMPETITOR_READ,
        json!({
            "competitorId": id_of(row),
            "name": opt_json(str_of(field(row, "found_name")).or_else(|| str_of(field(row, "name")))),
            "readAt": opt_json(iso_or_null(field(row, "read_at"))),
            "rating": if rating.is_null() { Value::Null } else { js_number_value(number(rating)) },
            "reviewCount": js_number_value(reviews),
        }),
    )
}

pub fn review_saved(row: &Row) -> BusinessEventInput {
    event(
        REVIEW_SAVED,
        json!({
            "reviewId": id_of(row),
            "sourceId": opt_json(str_of(field(row, "source_id"))),
            "site": crate::objects::text(field(row, "site")),
            "rating": js_number_value(number(field(row, "rating"))),
            "leftAt": opt_json(iso_or_null(field(row, "left_at"))),
            "repliedAt": opt_json(iso_or_null(field(row, "reply_at"))),
            "contactId": opt_json(str_of(field(row, "contact_id"))),
            "counts": field(row, "removed_at").is_null() && field(row, "deleted_at").is_null() && field(row, "spam").as_bool() != Some(true),
        }),
    )
}

pub fn request_saved(row: &Row) -> BusinessEventInput {
    let mut out = event(
        REQUEST_SAVED,
        json!({
            "requestId": id_of(row),
            "contactId": opt_json(str_of(field(row, "contact_id"))),
            "sourceId": opt_json(str_of(field(row, "source_id"))),
            "channel": crate::objects::text(field(row, "channel")),
            "status": crate::objects::text(field(row, "status")),
            "sentAt": opt_json(iso_or_null(field(row, "sent_at"))),
            "clickedAt": opt_json(iso_or_null(field(row, "clicked_at"))),
            "reviewId": opt_json(str_of(field(row, "review_id"))),
        }),
    );
    out.record_kind = Some("contact".into());
    out.record_id = Some(match field(row, "contact_id") {
        Value::Null => "null".into(),
        other => crate::objects::text(other),
    });
    out
}

fn dims(pairs: Vec<(&str, Value)>) -> Option<BTreeMap<String, Value>> {
    Some(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn yes_no(present: bool) -> Value {
    json!(if present { "yes" } else { "no" })
}

fn review_fact(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let id = str_of(get("reviewId"))?;
    let at = str_of(get("leftAt"))?;
    let replied = str_of(get("repliedAt"));
    let seconds = replied.as_ref().map(|r| {
        let a = madops_base::js::date_parse(r).map_or(f64::NAN, |v| v as f64);
        let b = madops_base::js::date_parse(&at).map_or(f64::NAN, |v| v as f64);
        let s = ((a - b) / 1000.0).round().max(0.0);
        if s.is_nan() { Value::Null } else { js_number_value(s) }
    });
    Some(FactOf {
        id,
        at: Some(at),
        contact_id: Some(str_of(get("contactId"))),
        deleted: Some(get("counts").as_bool() != Some(true)),
        dims: dims(vec![
            ("site", opt_json(str_of(get("site")))),
            ("sourceId", opt_json(str_of(get("sourceId")))),
            ("rating", num_of(get("rating")).map_or(Value::Null, js_number_value)),
            ("replied", yes_no(replied.is_some())),
            ("replySeconds", seconds.unwrap_or(Value::Null)),
        ]),
        ..FactOf::default()
    })
}

fn request_fact(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let id = str_of(get("requestId"))?;
    let at = str_of(get("sentAt"))?;
    Some(FactOf {
        id,
        at: Some(at),
        contact_id: Some(str_of(get("contactId"))),
        deleted: Some(get("status").as_str() != Some("sent")),
        dims: dims(vec![
            ("channel", opt_json(str_of(get("channel")))),
            ("sourceId", opt_json(str_of(get("sourceId")))),
            ("ledToReview", yes_no(str_of(get("reviewId")).is_some())),
            ("clicked", yes_no(str_of(get("clickedAt")).is_some())),
        ]),
        ..FactOf::default()
    })
}

fn testimonial_fact(d: &Map<String, Value>, at: &str) -> Option<FactOf> {
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let id = str_of(get("testimonialId"))?;
    Some(FactOf { id, at: Some(at.to_owned()), contact_id: Some(str_of(get("contactId"))), ..FactOf::default() })
}

const FIGURES: [&str; 7] = ["impressions", "reach", "engagement", "likes", "comments", "shares", "clicks"];

fn post_fact(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let post = str_of(get("postId"))?;
    let account = str_of(get("accountId"))?;
    let at = str_of(get("publishedAt"))?;
    let figures = get("figures").as_object().cloned().unwrap_or_default();
    let mut pairs = vec![("postId", json!(post)), ("accountId", json!(account)), ("network", opt_json(str_of(get("network"))))];
    for name in FIGURES {
        pairs.push((name, num_of(figures.get(name).unwrap_or(&Value::Null)).map_or(Value::Null, js_number_value)));
    }
    Some(FactOf {
        id: format!("{post}:{account}"),
        at: Some(at),
        dims: dims(pairs),
        deleted: if get("forgotten").as_bool() == Some(true) { Some(true) } else { None },
        ..FactOf::default()
    })
}

fn competitor_fact(d: &Map<String, Value>, _at: &str) -> Option<FactOf> {
    let get = |k: &str| d.get(k).unwrap_or(&Value::Null);
    let id = str_of(get("competitorId"))?;
    let at = str_of(get("readAt"))?;
    let rating = num_of(get("rating"));
    let day: String = at.encode_utf16().take(10).collect::<Vec<u16>>().iter().map(|u| char::from_u32(u32::from(*u)).unwrap_or('\u{fffd}')).collect();
    Some(FactOf {
        id: format!("{id}:{day}"),
        at: Some(at),
        dims: dims(vec![
            ("competitorId", json!(id)),
            ("competitor", opt_json(str_of(get("name")))),
            ("rating", rating.map_or(Value::Null, js_number_value)),
            ("rated", yes_no(rating.is_some())),
            ("reviews", js_number_value(num_of(get("reviewCount")).unwrap_or(0.0))),
        ]),
        ..FactOf::default()
    })
}

fn projection(event: &str, fact: &str, project: fn(&Map<String, Value>, &str) -> Option<FactOf>) -> Projection {
    Projection { event: event.into(), fact: fact.into(), each: None, project: Arc::new(project) }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn base(key: &str, name: &str, module: &str, unit: MetricUnit, fields: &[&str], date_by: &str, source: MetricSource) -> MetricDefinition {
    MetricDefinition {
        key: key.into(),
        name: name.into(),
        module: module.into(),
        views: None,
        unit,
        exact: true,
        rise_is_good: true,
        breakdowns: strings(fields),
        filters: strings(fields),
        date_by: vec![date_by.into()],
        values: None,
        breakdown_names: None,
        none_names: None,
        refs: None,
        source_model: None,
        source,
        projections: None,
        gaps: None,
    }
}

fn facts(fact: &str, measure: Measure, filter_where: Option<Vec<(&str, &str)>>) -> MetricSource {
    MetricSource::Facts(FactSource {
        fact: fact.into(),
        measure,
        running: false,
        site_totals: false,
        filter_where: filter_where.map(|w| w.into_iter().map(|(k, v)| (k.to_owned(), json!(v))).collect()),
        contact_fields: None,
        latest: None,
        record: None,
        ads: false,
    })
}

const REVIEW_FIELDS: [&str; 4] = ["site", "sourceId", "rating", "replied"];
const REQUEST_FIELDS: [&str; 2] = ["channel", "sourceId"];
const POST_FIELDS: [&str; 3] = ["network", "accountId", "postId"];
const COMPETITOR_FIELDS: [&str; 1] = ["competitorId"];

fn values(pairs: &[(&str, &[&str])]) -> Option<BTreeMap<String, Vec<String>>> {
    Some(pairs.iter().map(|(k, v)| ((*k).to_owned(), strings(v))).collect())
}

fn review(key: &str, name: &str, measure: Measure) -> MetricDefinition {
    let mut m = base(key, name, "reputation", MetricUnit::Count, &REVIEW_FIELDS, "leftAt", facts("review", measure, None));
    m.values = values(&[("replied", &["yes", "no"])]);
    m
}

fn formula(key: &str, name: &str, module: &str, unit: MetricUnit, parts: [&str; 2], filters: &[&str], date_by: &str) -> MetricDefinition {
    let mut m = base(key, name, module, unit, &[], date_by, MetricSource::Formula(FormulaSource { op: FormulaOp::Ratio, metrics: [parts[0].into(), parts[1].into()], scale: None }));
    m.filters = strings(filters);
    m
}

fn social(key: &str, name: &str, measure: Measure) -> MetricDefinition {
    base(key, name, "marketing", MetricUnit::Count, &POST_FIELDS, "publishedAt", facts("social-post", measure, None))
}

fn competitor(key: &str, name: &str, measure: Measure, filter_where: Option<Vec<(&str, &str)>>) -> MetricDefinition {
    base(key, name, "reputation", MetricUnit::Count, &COMPETITOR_FIELDS, "readAt", facts("competitor-reading", measure, filter_where))
}

fn requests(key: &str, name: &str, unit: MetricUnit, led: bool, measure: Measure, filter_where: Option<Vec<(&str, &str)>>) -> MetricDefinition {
    let fields: Vec<&str> = if led { vec!["channel", "sourceId", "ledToReview"] } else { REQUEST_FIELDS.to_vec() };
    let mut m = base(key, name, "reputation", unit, &fields, "sentAt", facts("review-request", measure, filter_where));
    m.values = if led { values(&[("ledToReview", &["yes", "no"]), ("channel", &["sms", "email", "whatsapp"])]) } else { values(&[("channel", &["sms", "email", "whatsapp"])]) };
    m
}

fn sum(field: &str) -> Measure {
    Measure::Sum(field.into())
}

pub fn marketing_metrics() -> Vec<MetricDefinition> {
    let mut reviews = review("reputation.reviews", "Reviews", Measure::Count);
    reviews.projections = Some(vec![projection(REVIEW_SAVED, "review", review_fact)]);
    let mut reply_rate = review("reputation.reply-rate", "Reply rate", Measure::Ratio { field: "replied".into(), is: "yes".into() });
    reply_rate.unit = MetricUnit::Ratio;
    let mut replied = review("reputation.replied", "Reviews replied to", Measure::Count);
    replied.source = facts("review", Measure::Count, Some(vec![("replied", "yes")]));
    let mut reply_seconds = review("reputation.reply-seconds", "Time to reply, summed", sum("replySeconds"));
    reply_seconds.unit = MetricUnit::Seconds;
    reply_seconds.rise_is_good = false;
    reply_seconds.source = facts("review", sum("replySeconds"), Some(vec![("replied", "yes")]));
    let mut reply_time = formula("reputation.reply-time", "Average time to reply", "reputation", MetricUnit::Seconds, ["reputation.reply-seconds", "reputation.replied"], &REVIEW_FIELDS, "leftAt");
    reply_time.rise_is_good = false;
    let mut sent = requests("reputation.requests-sent", "Review requests sent", MetricUnit::Count, true, Measure::Count, None);
    sent.projections = Some(vec![projection(REQUEST_SAVED, "review-request", request_fact)]);
    let mut testimonials = base("reputation.video-testimonials", "Video testimonials received", "reputation", MetricUnit::Count, &[], "receivedAt", facts("video-testimonial", Measure::Count, None));
    testimonials.projections = Some(vec![projection(TESTIMONIAL_RECEIVED, "video-testimonial", testimonial_fact)]);
    let mut posts = social("social.posts", "Social posts published", Measure::Count);
    posts.projections = Some(vec![projection(FIGURES_EVENT, "social-post", post_fact)]);
    let mut readings = competitor("reputation.competitor-readings", "Competitor readings", Measure::Count, None);
    readings.projections = Some(vec![projection(COMPETITOR_READ, "competitor-reading", competitor_fact)]);
    vec![
        reviews,
        review("reputation.rating-points", "Rating points", sum("rating")),
        formula("reputation.average-rating", "Average rating", "reputation", MetricUnit::Count, ["reputation.rating-points", "reputation.reviews"], &REVIEW_FIELDS, "leftAt"),
        reply_rate,
        replied,
        reply_seconds,
        reply_time,
        sent,
        requests("reputation.request-review-rate", "Requests that led to a review", MetricUnit::Ratio, false, Measure::Ratio { field: "ledToReview".into(), is: "yes".into() }, None),
        requests("reputation.requests-clicked", "Review requests clicked", MetricUnit::Count, true, Measure::Count, Some(vec![("clicked", "yes")])),
        testimonials,
        posts,
        social("social.impressions", "Impressions", sum("impressions")),
        social("social.reach", "Reach", sum("reach")),
        social("social.engagement", "Engagement", sum("engagement")),
        social("social.likes", "Likes", sum("likes")),
        social("social.comments", "Comments", sum("comments")),
        social("social.shares", "Shares", sum("shares")),
        social("social.clicks", "Clicks", sum("clicks")),
        readings,
        competitor("reputation.competitor-rated-readings", "Competitor readings with a rating", Measure::Count, Some(vec![("rated", "yes")])),
        competitor("reputation.competitor-rating-points", "Competitor rating points", sum("rating"), Some(vec![("rated", "yes")])),
        formula("reputation.competitor-rating", "Competitor rating", "reputation", MetricUnit::Count, ["reputation.competitor-rating-points", "reputation.competitor-rated-readings"], &COMPETITOR_FIELDS, "readAt"),
        competitor("reputation.competitor-review-points", "Competitor reviews, summed over readings", sum("reviews"), None),
        formula("reputation.competitor-review-count", "Competitor review count", "reputation", MetricUnit::Count, ["reputation.competitor-review-points", "reputation.competitor-readings"], &COMPETITOR_FIELDS, "readAt"),
    ]
}
