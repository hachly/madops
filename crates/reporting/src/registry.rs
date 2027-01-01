// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::ads::BUYER;
use madops_base::indexmap::IndexMap;
use madops_base::seams::declared::reporting::{
    FactOf, FactRecord, FactSource, FormulaOp, FormulaSource, GapSource, Measure, MetricRef, MetricSource, MetricUnit, OrderedMetricDefinition, Projection, RecordSource,
    SourceModel, Stopped,
};
use madops_base::shared::js;
use madops_base::shared::wall_clock::is_local_date;
use madops_base::visit_source::CLICK_KINDS;
use serde_json::{Map, Value, json};

use crate::words::say;

pub const CALL_STATUSES: [&str; 6] = ["answered", "voicemail", "missed", "busy", "failed", "blocked"];
pub const BOOKING_STATUSES: [&str; 5] = ["booked", "confirmed", "showed", "no-show", "cancelled"];
pub const TAKES_PLACE: &str = "appointment";
const CANCELLED: &str = "booking-cancelled";
const MOVED: &str = "booking-moved";
pub const BOOKING_FACTS: [&str; 3] = ["booking", CANCELLED, MOVED];
pub const WORKFLOW_STATUSES: [&str; 4] = ["draft", "published", "paused", "unpublished"];

type Data = Map<String, Value>;

pub fn str_of(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

pub fn num_of(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) if !s.is_empty() => Some(js::number(s)).filter(|f| f.is_finite()),
        _ => None,
    }
}

fn sv(v: Option<&Value>) -> Value {
    str_of(v).map_or(Value::Null, Value::String)
}

fn nv(n: f64) -> Value {
    madops_base::z::number_value(n)
}

fn dims(pairs: Vec<(&str, Value)>) -> Option<BTreeMap<String, Value>> {
    Some(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn obj(v: Option<&Value>) -> Option<&Data> {
    v.and_then(Value::as_object)
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn names<M: FromIterator<(String, String)>>(pairs: &[(&str, &str)]) -> Option<M> {
    Some(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
}

fn values(pairs: &[(&str, &[&str])]) -> Option<IndexMap<String, Vec<String>>> {
    Some(pairs.iter().map(|(k, v)| ((*k).to_owned(), strings(v))).collect())
}

fn projection(event: &str, fact: &str, project: impl Fn(&Data, &str) -> Option<FactOf> + Send + Sync + 'static) -> Projection {
    Projection { event: event.into(), fact: fact.into(), each: None, project: Arc::new(project) }
}

fn counted(fact: &str, list: &str, measured: impl Fn(&Data) -> Option<Vec<(&'static str, Value)>> + Send + Sync + 'static) -> Projection {
    Projection {
        each: Some(list.into()),
        ..projection("payments.sale.counted", fact, move |d, _| {
            let micros = num_of(d.get("micros")).unwrap_or(0.0);
            Some(FactOf {
                id: str_of(d.get("id"))?,
                at: str_of(d.get("at")),
                value: Some(micros),
                currency: Some(str_of(d.get("currency"))),
                contact_id: Some(str_of(d.get("contactId"))),
                deleted: Some(micros == 0.0 && num_of(d.get("quantity")).unwrap_or(0.0) == 0.0),
                dims: dims(measured(d)?),
                ..FactOf::default()
            })
        })
    }
}

fn call_projections() -> Vec<Projection> {
    ["calls.ended", "calls.updated"]
        .into_iter()
        .map(|event| {
            projection(event, "call", |d, _| {
                let id = str_of(d.get("callId"))?;
                let at = str_of(d.get("startedAt"))?;
                Some(FactOf {
                    id,
                    at: Some(at),
                    contact_id: Some(str_of(d.get("contactId"))),
                    dims: dims(vec![
                        ("direction", sv(d.get("direction"))),
                        ("status", sv(d.get("status"))),
                        ("source", sv(d.get("source"))),
                        ("numberId", sv(d.get("numberId"))),
                        ("userId", sv(d.get("userId"))),
                        ("contactId", sv(d.get("contactId"))),
                        ("talkSeconds", nv(num_of(d.get("talkSeconds")).unwrap_or(0.0))),
                        ("firstCall", Value::Bool(d.get("firstCall") == Some(&Value::Bool(true)))),
                    ]),
                    ..FactOf::default()
                })
            })
        })
        .collect()
}

const BOOKING_EVENTS: [&str; 2] = ["calendars.booking.saved", "calendars.booking.deleted"];

fn booking_dims(d: &Data) -> Vec<(&'static str, Value)> {
    let status = str_of(d.get("status"));
    vec![
        ("status", sv(d.get("status"))),
        ("calendarId", sv(d.get("calendarId"))),
        ("userId", sv(d.get("userId"))),
        ("userIds", d.get("userIds").cloned().unwrap_or(Value::Null)),
        ("source", sv(d.get("source"))),
        ("decided", Value::Bool(matches!(status.as_deref(), Some("showed" | "no-show")))),
        ("rescheduled", Value::Bool(num_of(d.get("reschedules")).unwrap_or(0.0) > 0.0)),
    ]
}

fn booking_gone(event: &str, d: &Data) -> bool {
    event.ends_with(".deleted") || str_of(d.get("status")).is_none_or(|status| status == "held")
}

fn booking_projections() -> Vec<Projection> {
    BOOKING_EVENTS
        .into_iter()
        .map(|event| {
            projection(event, "booking", move |d, _| {
                Some(FactOf {
                    id: str_of(d.get("bookingId"))?,
                    at: Some(str_of(d.get("bookedAt"))?),
                    at_other: Some(str_of(d.get("startsAt"))),
                    contact_id: Some(str_of(d.get("contactId"))),
                    deleted: Some(booking_gone(event, d)),
                    dims: dims(booking_dims(d)),
                    ..FactOf::default()
                })
            })
        })
        .collect()
}

fn cancelled_projections() -> Vec<Projection> {
    BOOKING_EVENTS
        .into_iter()
        .map(|event| {
            projection(event, CANCELLED, move |d, _| {
                let cancelled = str_of(Some(d.get("cancelledAt")?));
                Some(FactOf {
                    id: str_of(d.get("bookingId"))?,
                    deleted: Some(cancelled.is_none() || booking_gone(event, d)),
                    at: cancelled.or_else(|| str_of(d.get("bookedAt"))),
                    contact_id: Some(str_of(d.get("contactId"))),
                    dims: dims(booking_dims(d)),
                    ..FactOf::default()
                })
            })
        })
        .collect()
}

fn moved_projections() -> Vec<Projection> {
    BOOKING_EVENTS
        .into_iter()
        .map(|event| Projection {
            each: Some("moves".into()),
            ..projection(event, MOVED, move |d, _| {
                let booking = str_of(d.get("bookingId"))?;
                let mut pairs = booking_dims(d);
                pairs.push(("bookingId", json!(booking)));
                Some(FactOf {
                    id: format!("{booking}:{}", d.get("move")?),
                    at: Some(str_of(d.get("movedAt"))?),
                    contact_id: Some(str_of(d.get("contactId"))),
                    deleted: Some(booking_gone(event, d) || d.get("undone") == Some(&Value::Bool(true))),
                    dims: dims(pairs),
                    ..FactOf::default()
                })
            })
        })
        .collect()
}

fn sale_dims(d: &Data) -> Vec<(&'static str, Value)> {
    let from = d.get("from");
    let mut pairs = campaign_dims(from);
    for key in ["campaignId", "pageId", "funnelId", "step", "version"] {
        pairs.push((key, sv(from.and_then(|f| f.get(key)))));
    }
    pairs
}

fn no_new_money(d: &Data) -> bool {
    d.get("isNewMoney") == Some(&Value::Bool(false))
}

fn only_new_money(fact: &str, paid: bool) -> Projection {
    Projection {
        each: Some("money".into()),
        ..projection("payments.sale.counted", fact, move |d, _| {
            (no_new_money(d) && (d.get("id") == d.get("paymentId")) == paid).then_some(())?;
            Some(FactOf { id: str_of(d.get("id"))?, at: str_of(d.get("at")), deleted: Some(true), ..FactOf::default() })
        })
    }
}

fn payment_projections() -> Vec<Projection> {
    vec![only_new_money("payment", true), projection("payments.payment.succeeded", "payment", |d, at| {
        (!no_new_money(d)).then_some(())?;
        let id = str_of(d.get("paymentId"))?;
        let mut pairs = sale_dims(d);
        if d.contains_key("opportunityId") {
            pairs.push(("opportunityId", sv(d.get("opportunityId"))));
        }
        Some(FactOf {
            id,
            at: Some(str_of(d.get("paidAt")).unwrap_or_else(|| at.to_owned())),
            value: Some(num_of(d.get("amountMicros")).unwrap_or(0.0)),
            currency: Some(str_of(d.get("currency"))),
            contact_id: Some(str_of(d.get("contactId"))),
            dims: dims(pairs),
            ..FactOf::default()
        })
    }), projection("payments.payment.taken-back", "payment", |d, at| {
        Some(FactOf { id: str_of(d.get("paymentId"))?, at: Some(at.to_owned()), deleted: Some(true), ..FactOf::default() })
    })]
}

fn refund_projections() -> Vec<Projection> {
    vec![
        only_new_money("refund", false),
        projection("payments.refund.made", "refund", |d, at| {
            (!no_new_money(d)).then_some(())?;
            let id = str_of(d.get("refundId"))?;
            Some(FactOf {
                id,
                at: Some(at.to_owned()),
                value: Some(num_of(d.get("amount")).unwrap_or(0.0)),
                currency: Some(str_of(d.get("currency"))),
                contact_id: Some(str_of(d.get("contactId"))),
                dims: dims(sale_dims(d)),
                ..FactOf::default()
            })
        }),
        projection("payments.refund.settled", "refund", |d, at| {
            (d.get("status")?.as_str()? == "failed").then_some(())?;
            Some(FactOf { id: str_of(d.get("refundId"))?, at: Some(at.to_owned()), deleted: Some(true), ..FactOf::default() })
        }),
    ]
}

fn message_projections() -> Vec<Projection> {
    [("conversations.message.received", "inbound"), ("conversations.message.sent", "outbound")]
        .into_iter()
        .map(|(event, direction)| {
            projection(event, "message", move |d, at| {
                let id = str_of(d.get("messageId"))?;
                let status = d.get("status").and_then(Value::as_str);
                let stopped = direction == "outbound" && matches!(status, Some("blocked" | "failed"));
                Some(FactOf {
                    id,
                    at: Some(str_of(d.get("at")).unwrap_or_else(|| at.to_owned())),
                    contact_id: Some(str_of(d.get("contactId"))),
                    deleted: Some(stopped),
                    dims: dims(vec![("direction", json!(direction)), ("channel", sv(d.get("channel")))]),
                    ..FactOf::default()
                })
            })
        })
        .collect()
}

fn workflow_projections() -> Vec<Projection> {
    vec![projection("workflows.workflow.saved", "workflow", |d, at| {
        let id = str_of(d.get("workflowId"))?;
        Some(FactOf {
            id,
            at: Some(str_of(d.get("createdAt")).unwrap_or_else(|| at.to_owned())),
            deleted: Some(d.get("deleted") == Some(&Value::Bool(true))),
            dims: dims(vec![("status", sv(d.get("status")))]),
            ..FactOf::default()
        })
    })]
}

fn enrollment_projections() -> Vec<Projection> {
    vec![projection("workflows.enrollment.started", "workflow-enrollment", |d, at| {
        let id = str_of(d.get("enrollmentId"))?;
        Some(FactOf {
            id,
            at: Some(str_of(d.get("at")).unwrap_or_else(|| at.to_owned())),
            contact_id: Some(str_of(d.get("contactId"))),
            dims: dims(vec![("workflowId", sv(d.get("workflowId"))), ("startedBy", sv(d.get("startedBy"))), ("triggerId", sv(d.get("triggerId")))]),
            ..FactOf::default()
        })
    })]
}

fn step_error_projections() -> Vec<Projection> {
    vec![projection("workflows.step.errored", "workflow-step-error", |d, at| {
        let id = str_of(d.get("errorId"))?;
        Some(FactOf {
            id,
            at: Some(str_of(d.get("at")).unwrap_or_else(|| at.to_owned())),
            dims: dims(vec![("workflowId", sv(d.get("workflowId"))), ("stepId", sv(d.get("stepId"))), ("outcome", sv(d.get("outcome")))]),
            ..FactOf::default()
        })
    })]
}

fn trigger_try_projections() -> Vec<Projection> {
    vec![projection("workflows.trigger.tried", "workflow-trigger-try", |d, at| {
        let id = str_of(d.get("tryId"))?;
        Some(FactOf {
            id,
            at: Some(str_of(d.get("at")).unwrap_or_else(|| at.to_owned())),
            dims: dims(vec![
                ("workflowId", sv(d.get("workflowId"))),
                ("triggerId", sv(d.get("triggerId"))),
                ("triggerKind", sv(d.get("triggerKind"))),
                ("matched", Value::Bool(d.get("matched") == Some(&Value::Bool(true)))),
                ("reason", sv(d.get("reason"))),
            ]),
            ..FactOf::default()
        })
    })]
}

const EPOCH_DATE: &str = "1970-01-01";

fn date_part(v: Option<&Value>) -> String {
    str_of(v).map(|s| js::slice(&s, 0, Some(10))).unwrap_or_default()
}

fn won_fact(d: &Data, won: Option<&Data>) -> Option<FactOf> {
    let id = str_of(d.get("opportunityId"))?;
    let of = |key: &str| won.and_then(|w| w.get(key));
    let date = date_part(of("closedOn"));
    let won = is_local_date(&date);
    Some(FactOf {
        id,
        on: Some(if won { date } else { EPOCH_DATE.to_owned() }),
        value: Some(num_of(of("amountMicros")).unwrap_or(0.0)),
        currency: Some(str_of(of("currency"))),
        contact_id: Some(str_of(d.get("contactId"))),
        deleted: Some(!won),
        dims: dims(vec![
            ("ownerId", sv(d.get("ownerId"))),
            ("pipelineId", sv(of("pipelineId"))),
            ("firstSource", str_of(d.get("firstSource")).or_else(|| str_of(d.get("source"))).map_or(Value::Null, Value::String)),
            ("latestSource", str_of(d.get("latestSource")).or_else(|| str_of(d.get("source"))).map_or(Value::Null, Value::String)),
        ]),
        ..FactOf::default()
    })
}

fn won_projections() -> Vec<Projection> {
    vec![projection("opportunities.won-revenue", "won", |d, _| won_fact(d, obj(d.get("after"))))]
}

fn closed_fact(d: &Data, state: Option<&Data>) -> Option<FactOf> {
    let id = str_of(d.get("opportunityId"))?;
    let given = state.and_then(|s| s.get("status")).and_then(Value::as_str);
    let status = given.filter(|g| *g == "won" || *g == "lost");
    let date = date_part(state.and_then(|s| s.get("closedOn")));
    let closed = status.is_some() && is_local_date(&date);
    Some(FactOf {
        id,
        on: Some(if closed { date } else { EPOCH_DATE.to_owned() }),
        contact_id: Some(str_of(d.get("contactId"))),
        deleted: Some(!closed),
        dims: dims(vec![
            ("status", if closed { status.map_or(Value::Null, |s| json!(s)) } else { Value::Null }),
            ("lostReason", if closed && status == Some("lost") { sv(state.and_then(|s| s.get("lostReason"))) } else { Value::Null }),
            ("pipelineId", sv(state.and_then(|s| s.get("pipelineId")))),
            ("ownerId", sv(state.and_then(|s| s.get("ownerId")))),
        ]),
        ..FactOf::default()
    })
}

fn closed_projections() -> Vec<Projection> {
    vec![projection("opportunities.closed-changed", "closed", |d, _| closed_fact(d, obj(d.get("after"))))]
}

const OPPORTUNITY_DIMS: [&str; 12] =
    ["pipelineId", "stageId", "status", "source", "ownerId", "tags", "lostReason", "expectedCloseDate", "closedOn", "stageEnteredAt", "closeDateSlips", "stagesEntered"];
const OPPORTUNITY_FILTERS: [&str; 10] = ["pipelineId", "stageId", "status", "source", "ownerId", "tags", "lostReason", "expectedCloseDate", "closedOn", "stageEnteredAt"];
const CLOSED_DIMS: [&str; 2] = ["ownerId", "pipelineId"];

fn site_dims(d: &Data) -> Vec<(&'static str, Value)> {
    vec![
        ("visitorId", sv(d.get("visitorId"))),
        ("pageId", sv(d.get("pageId"))),
        ("funnelId", sv(d.get("funnelId"))),
        ("step", sv(d.get("step"))),
        ("version", sv(d.get("version"))),
    ]
}

fn page_projections() -> Vec<Projection> {
    vec![
        projection("sites.page.viewed", "page-view", |d, _| {
            let id = str_of(d.get("viewId"))?;
            let at = str_of(d.get("at"))?;
            if d.get("crawler") == Some(&Value::Bool(true)) {
                return None;
            }
            Some(FactOf { id, at: Some(at), dims: dims(site_dims(d)), ..FactOf::default() })
        }),
        projection("sites.opt-in", "opt-in", |d, _| {
            let id = str_of(d.get("optInId"))?;
            let at = str_of(d.get("at"))?;
            Some(FactOf { id, at: Some(at), contact_id: Some(str_of(d.get("contactId"))), dims: dims(site_dims(d)), ..FactOf::default() })
        }),
    ]
}

fn campaign_dims(touch: Option<&Value>) -> Vec<(&'static str, Value)> {
    let empty = Map::new();
    let t = obj(touch).unwrap_or(&empty);
    let utm = obj(t.get("utm")).unwrap_or(&empty);
    vec![
        ("source", sv(t.get("source"))),
        ("utmSource", sv(utm.get("source"))),
        ("utmMedium", sv(utm.get("medium"))),
        ("utmCampaign", sv(utm.get("campaign"))),
        ("utmTerm", sv(utm.get("term"))),
        ("utmContent", sv(utm.get("content"))),
    ]
}

pub fn touch_fields() -> BTreeMap<String, String> {
    [("utmSource", "utmSource"), ("utmCampaign", "utmCampaign")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

fn form_projections() -> Vec<Projection> {
    vec![
        projection("sites.form.submitted", "form-submission", |d, at| {
            let id = str_of(d.get("submissionId"))?;
            let click = obj(d.get("click"));
            let click_kind = str_of(click.and_then(|c| c.get("kind")));
            let mut pairs = vec![
                ("formId", sv(d.get("formId"))),
                ("kind", sv(d.get("kind"))),
                ("page", sv(d.get("page"))),
                ("clickId", sv(click.and_then(|c| c.get("id")))),
                ("clickKind", click_kind.filter(|k| CLICK_KINDS.contains(&k.as_str())).map_or(Value::Null, Value::String)),
                ("made", Value::Bool(d.get("contactMade") == Some(&Value::Bool(true)))),
            ];
            pairs.extend(campaign_dims(d.get("touch")));
            Some(FactOf { id, at: Some(at.to_owned()), contact_id: Some(str_of(d.get("contactId"))), dims: dims(pairs), ..FactOf::default() })
        }),
        projection("sites.page.viewed", "visit-touch", |d, _| {
            let id = str_of(d.get("viewId"))?;
            let at = str_of(d.get("at"))?;
            let contact_id = str_of(d.get("contactId"))?;
            if d.get("crawler") == Some(&Value::Bool(true)) || !d.get("touch").is_some_and(Value::is_object) {
                return None;
            }
            let mut pairs = vec![("page", sv(d.get("url")))];
            pairs.extend(campaign_dims(d.get("touch")));
            Some(FactOf { id, at: Some(at), contact_id: Some(Some(contact_id)), dims: dims(pairs), ..FactOf::default() })
        }),
        projection("conversations.ad.opened", "visit-touch", |d, at| {
            Some(FactOf {
                id: str_of(d.get("messageId"))?,
                at: Some(at.to_owned()),
                contact_id: Some(Some(str_of(d.get("contactId"))?)),
                dims: dims(campaign_dims(d.get("touch"))),
                ..FactOf::default()
            })
        }),
    ]
}

fn ad_projections() -> Vec<Projection> {
    vec![projection("ads.spend.synced", "ad-spend", |d, _| {
        let ad = str_of(d.get("adId"))?;
        let day = str_of(d.get("day"))?;
        if !is_local_date(&day) {
            return None;
        }
        let n = |k: &str| nv(num_of(d.get(k)).unwrap_or(0.0));
        Some(FactOf {
            id: format!("{ad}:{day}"),
            on: Some(day),
            value: Some(num_of(d.get("amountMicros")).unwrap_or(0.0)),
            currency: Some(str_of(d.get("currency"))),
            dims: dims(vec![
                ("adId", json!(ad)),
                ("adSetId", sv(d.get("adSetId"))),
                ("adCampaignId", sv(d.get("adCampaignId"))),
                ("adCampaignName", sv(d.get("adCampaignName"))),
                ("adCampaignRef", sv(d.get("adCampaignRef"))),
                ("adAccountId", sv(d.get("adAccountId"))),
                ("campaignId", sv(d.get("campaignId"))),
                ("network", sv(d.get("network"))),
                ("impressions", n("impressions")),
                ("clicks", n("clicks")),
                ("results", n("results")),
                ("leads", n("leads")),
                ("conversions", n("conversions")),
                ("newContacts", n("newContacts")),
            ]),
            ..FactOf::default()
        })
    })]
}

fn ad_catalogue_projections() -> Vec<Projection> {
    vec![
        projection("change/ad-campaign", "ad-campaign-catalogue", |d, at| {
            let id = str_of(d.get("id"))?;
            Some(FactOf {
                id,
                at: Some(at.to_owned()),
                deleted: Some(d.get("deleted") == Some(&Value::Bool(true))),
                dims: dims(vec![
                    ("adAccountId", sv(d.get("ad_account_id"))),
                    ("adCampaignName", sv(d.get("name"))),
                    ("adCampaignRef", sv(d.get("external_ref"))),
                    ("catalogueVersion", sv(d.get("version"))),
                ]),
                ..FactOf::default()
            })
        }),
        projection("change/ad-account", "ad-account-catalogue", |d, at| {
            let id = str_of(d.get("id"))?;
            Some(FactOf {
                id,
                at: Some(at.to_owned()),
                deleted: Some(d.get("deleted") == Some(&Value::Bool(true))),
                dims: dims(vec![("network", sv(d.get("network"))), ("catalogueVersion", sv(d.get("version")))]),
                ..FactOf::default()
            })
        }),
    ]
}

fn ad_contact_projections() -> Vec<Projection> {
    vec![projection("ads.contact.linked", "ad-contact", |d, at| {
        let contact_id = str_of(d.get("contactId"))?;
        Some(FactOf {
            id: contact_id.clone(),
            at: Some(str_of(d.get("at")).unwrap_or_else(|| at.to_owned())),
            contact_id: Some(Some(contact_id)),
            dims: dims(vec![
                ("adId", sv(d.get("adId"))),
                ("adSetId", sv(d.get("adSetId"))),
                ("adCampaignId", sv(d.get("adCampaignId"))),
                ("adAccountId", sv(d.get("adAccountId"))),
                ("network", sv(d.get("network"))),
                ("via", sv(d.get("via"))),
            ]),
            ..FactOf::default()
        })
    })]
}

fn funnel_of(d: &Data) -> Option<&str> {
    d.get("from")?.get("funnelId")?.as_str()
}

fn sale_projections() -> Vec<Projection> {
    vec![
        projection("payments.order.paid", "funnel-sale", |d, at| {
            funnel_of(d)?;
            let mut pairs = sale_dims(d);
            pairs.push(("quantity", nv(num_of(d.get("quantity")).unwrap_or(1.0))));
            Some(FactOf {
                id: str_of(d.get("orderId"))?,
                at: Some(str_of(d.get("paidAt")).unwrap_or_else(|| at.to_owned())),
                value: Some(0.0),
                currency: Some(str_of(d.get("currency"))),
                contact_id: Some(str_of(d.get("contactId"))),
                dims: dims(pairs),
                ..FactOf::default()
            })
        }),
        counted("funnel-sale", "money", |d| {
            funnel_of(d)?;
            let mut pairs = sale_dims(d);
            pairs.push(("part", json!("money")));
            Some(pairs)
        }),
        projection("sites.funnel.sale", "funnel-sale", |d, _| {
            let id = str_of(d.get("saleId"))?;
            let at = str_of(d.get("at"))?;
            let mut pairs = site_dims(d);
            pairs.push(("quantity", nv(num_of(d.get("quantity")).unwrap_or(1.0))));
            Some(FactOf {
                id,
                at: Some(at),
                value: Some(num_of(d.get("amountMicros")).unwrap_or(0.0)),
                currency: Some(str_of(d.get("currency"))),
                contact_id: Some(str_of(d.get("contactId"))),
                dims: dims(pairs),
                ..FactOf::default()
            })
        }),
    ]
}

fn strip_end_dots(text: &str) -> String {
    let mut end = text.len();
    for (i, c) in text.char_indices().rev() {
        if c == '.' || js::is_space(c) {
            end = i;
        } else {
            break;
        }
    }
    text[..end].to_owned()
}

fn ad_gaps() -> GapSource {
    GapSource {
        tool: "ad-accounts.list".into(),
        input: Map::new(),
        field: "adAccountId".into(),
        stopped: Arc::new(|data, language| {
            data.get("adAccounts")
                .and_then(Value::as_array)
                .map(|accounts| {
                    accounts
                        .iter()
                        .filter(|a| a.get("status").and_then(Value::as_str) != Some("connected"))
                        .map(|a| {
                            let name = js_text(a.get("name"));
                            let status = a.get("status").and_then(Value::as_str);
                            let reason = match a.get("statusReason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                                Some(r) => format!(" ({})", strip_end_dots(r)),
                                None => String::new(),
                            };
                            Stopped {
                                id: js_text(a.get("id")),
                                since: a.get("syncedAt").and_then(Value::as_str).map(str::to_owned),
                                reason: say(
                                    language,
                                    if status == Some("disconnected") {
                                        "{name} was disconnected{reason}, so its figures stop at its last sync. Reconnect it to fill in these days."
                                    } else {
                                        "{name} lost its connection and needs to reconnect{reason}, so its figures stop at its last sync. Reconnect it to fill in these days."
                                    },
                                    &[("name", &name), ("reason", &reason)],
                                ),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        }),
    }
}

fn js_text(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".into(),
        Some(other) => madops_base::json::stringify(other),
    }
}

fn reference(word: &str, tool: &str, input: impl Fn(&str) -> Map<String, Value> + Send + Sync + 'static, holds: Option<madops_base::seams::declared::reporting::RefHolds>) -> MetricRef {
    MetricRef { word: word.into(), tool: tool.into(), input: Arc::new(input), holds }
}

fn by_id(id: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m
}

fn number_ref() -> MetricRef {
    reference(
        "number",
        "phone-numbers.list",
        |_| {
            let mut m = Map::new();
            m.insert("includeReleased".into(), json!(true));
            m
        },
        Some(Arc::new(|data, id| data.get("numbers").and_then(Value::as_array).is_some_and(|ns| ns.iter().any(|n| n.get("id").and_then(Value::as_str) == Some(id))))),
    )
}

fn calendar_ref() -> MetricRef {
    reference("Calendar", "calendars.get", by_id, None)
}

fn pipeline_ref() -> MetricRef {
    reference("pipeline", "pipelines.get", by_id, None)
}

fn contact_ref() -> MetricRef {
    reference("Contact", "contacts.get", by_id, None)
}

fn site_refs() -> Option<IndexMap<String, MetricRef>> {
    let page = reference("page", "sites.pages.get", by_id, None);
    let funnel = reference("funnel", "sites.projects.get", by_id, Some(Arc::new(|data, _| data.get("type").and_then(Value::as_str) == Some("funnel"))));
    Some([("pageId".to_owned(), page), ("funnelId".to_owned(), funnel)].into_iter().collect())
}

fn refs(pairs: Vec<(&str, MetricRef)>) -> Option<IndexMap<String, MetricRef>> {
    Some(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn site_values() -> Option<IndexMap<String, Vec<String>>> {
    values(&[("version", &["a", "b"])])
}

const PAID_FROM: [&str; 6] = ["source", "utmSource", "utmCampaign", "campaignId", "pageId", "funnelId"];
const SITE_FIELDS: [&str; 4] = ["pageId", "funnelId", "step", "version"];
const AD_DIMS: [&str; 6] = ["adId", "adSetId", "adCampaignId", "adAccountId", "campaignId", "network"];
const AD_SALE_DIMS: [&str; 5] = ["adId", "adSetId", "adCampaignId", "adAccountId", "network"];

pub(crate) fn def(key: &str, name: &str, module: &str, unit: MetricUnit, rise_is_good: bool, breakdowns: &[&str], filters: &[&str], date_by: &[&str], source: MetricSource) -> OrderedMetricDefinition {
    OrderedMetricDefinition {
        key: key.into(),
        name: name.into(),
        module: module.into(),
        views: None,
        unit,
        exact: true,
        rise_is_good,
        breakdowns: strings(breakdowns),
        filters: strings(filters),
        date_by: strings(date_by),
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

fn records(kind: &str, sum: Option<&str>) -> RecordSource {
    RecordSource { kind: kind.into(), sum: sum.map(str::to_owned), filter: None, aliases: None, latest: None, empty: None, touch_fields: None, custom_fields: true, without_imported: false, dated: None }
}

fn facts(fact: &str, measure: Measure) -> FactSource {
    FactSource { fact: fact.into(), measure, running: false, site_totals: false, filter_where: None, contact_fields: None, latest: None, record: None, ads: false }
}

fn facts_where(fact: &str, measure: Measure, pairs: &[(&str, Value)]) -> MetricSource {
    MetricSource::Facts(FactSource { filter_where: Some(pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()), ..facts(fact, measure) })
}

fn sum(field: &str) -> Measure {
    Measure::Sum(field.into())
}

fn ratio(field: &str, is: &str) -> Measure {
    Measure::Ratio { field: field.into(), is: is.into() }
}

fn formula(op: FormulaOp, a: &str, b: &str, scale: Option<f64>) -> MetricSource {
    MetricSource::Formula(FormulaSource { op, metrics: [a.into(), b.into()], scale })
}

fn record(kind: &str, sum: Option<&str>, fields: Option<&[&str]>) -> Option<FactRecord> {
    Some(FactRecord { kind: kind.into(), sum: sum.map(str::to_owned), fields: fields.map(strings) })
}

fn booking_names(m: &mut OrderedMetricDefinition) {
    m.breakdown_names = names(&[("status", "Status"), ("calendarId", "Calendar"), ("userId", "Team member"), ("source", "Source"), ("weekday", "Weekday")]);
    m.none_names = names(&[("source", "Other")]);
}

fn ad_sales(key: &str, name: &str, money: bool, won: bool) -> OrderedMetricDefinition {
    let measure = if money { sum("value") } else { Measure::Distinct(BUYER.into()) };
    let source = if won {
        FactSource {
            contact_fields: names(&[("firstSource", "source")]),
            record: if money { record("opportunity", Some("value"), None) } else { record("opportunity", None, None) },
            ads: true,
            ..facts("won", measure)
        }
    } else {
        FactSource { contact_fields: names(&[("source", "source")]), ads: true, ..facts(if money { "sale" } else { "payment" }, measure) }
    };
    let mut m = def(
        key,
        name,
        "marketing",
        if money { MetricUnit::Money } else { MetricUnit::Count },
        true,
        &AD_SALE_DIMS,
        &AD_SALE_DIMS,
        &[if won { "closedOn" } else { "paidAt" }],
        MetricSource::Facts(source),
    );
    m.views = Some(if won { vec!["opportunities".to_owned()] } else { vec!["payments".to_owned(), "opportunities".to_owned()] });
    if key == "ads.won-revenue" {
        let mut p = ad_contact_projections();
        p.extend(ad_catalogue_projections());
        m.projections = Some(p);
    }
    m
}

fn ad_formula(key: &str, name: &str, unit: MetricUnit, rise: bool, op: FormulaOp, metrics: [&str; 2]) -> OrderedMetricDefinition {
    def(key, name, "marketing", unit, rise, &AD_SALE_DIMS, &AD_SALE_DIMS, &["day"], formula(op, metrics[0], metrics[1], None))
}

fn ad_count(key: &str, name: &str, field: &str) -> OrderedMetricDefinition {
    let mut m = def(key, name, "marketing", MetricUnit::Count, true, &AD_DIMS, &AD_DIMS, &["day"], MetricSource::Facts(facts("ad-spend", sum(field))));
    m.gaps = Some(ad_gaps());
    m
}

fn ad_ratio(key: &str, name: &str, unit: MetricUnit, rise: bool, metrics: [&str; 2], scale: Option<f64>) -> OrderedMetricDefinition {
    def(key, name, "marketing", unit, rise, &[], &AD_DIMS, &["day"], formula(FormulaOp::Ratio, metrics[0], metrics[1], scale))
}

fn opportunity_records(key: &str, name: &str, unit: MetricUnit, rise: bool, sum: Option<&str>) -> OrderedMetricDefinition {
    let mut m = def(key, name, "opportunities", unit, rise, &OPPORTUNITY_DIMS, &OPPORTUNITY_FILTERS, &["createdAt"], MetricSource::Records(records("opportunity", sum)));
    m.refs = refs(vec![("pipelineId", pipeline_ref())]);
    m
}

fn closed(key: &str, name: &str, rise: bool, dims: &[&str], source: FactSource) -> OrderedMetricDefinition {
    let mut m = def(key, name, "opportunities", MetricUnit::Count, rise, dims, dims, &["closedOn"], MetricSource::Facts(source));
    m.refs = refs(vec![("pipelineId", pipeline_ref())]);
    m
}

fn paid(key: &str, name: &str, unit: MetricUnit, rise: bool, date_by: &str, source: MetricSource) -> OrderedMetricDefinition {
    let mut m = def(key, name, "payments", unit, rise, &PAID_FROM, &PAID_FROM, &[date_by], source);
    m.refs = site_refs();
    m.none_names = names(&[("source", "Other payments"), ("campaignId", "No Campaign"), ("pageId", "No page"), ("funnelId", "No funnel")]);
    m
}

fn sold(key: &str, name: &str, unit: MetricUnit, summed: &str) -> OrderedMetricDefinition {
    let mut m = def(key, name, "payments", unit, true, &["productId"], &["productId"], &["day"], MetricSource::Facts(facts("item-sold", sum(summed))));
    m.refs = refs(vec![("productId", reference("product", "payments.products.get", by_id, None))]);
    m
}

fn booking(key: &str, name: &str, unit: MetricUnit, rise: bool, breakdowns: &[&str], filters: &[&str], source: MetricSource, statuses: bool) -> OrderedMetricDefinition {
    let mut m = def(key, name, "calendars", unit, rise, breakdowns, filters, &[TAKES_PLACE, "booked"], source);
    m.refs = refs(vec![("calendarId", calendar_ref())]);
    if statuses {
        m.values = values(&[("status", &BOOKING_STATUSES)]);
    }
    booking_names(&mut m);
    m
}

fn call(key: &str, name: &str, unit: MetricUnit, breakdowns: &[&str], filters: &[&str], source: MetricSource) -> OrderedMetricDefinition {
    let mut m = def(key, name, "phone", unit, true, breakdowns, filters, &["startedAt"], source);
    m.refs = refs(vec![("numberId", number_ref()), ("contactId", contact_ref())]);
    m
}

fn site(key: &str, name: &str, unit: MetricUnit, breakdowns: &[&str], date_by: &str, source: MetricSource) -> OrderedMetricDefinition {
    let mut m = def(key, name, "sites", unit, true, breakdowns, &SITE_FIELDS, &[date_by], source);
    m.refs = site_refs();
    m.values = site_values();
    m
}

fn site_facts(fact: &str, measure: Measure) -> MetricSource {
    MetricSource::Facts(FactSource { site_totals: true, ..facts(fact, measure) })
}

fn workflow(key: &str, name: &str, rise: bool, breakdowns: &[&str], filters: &[&str], date_by: &str, source: MetricSource) -> OrderedMetricDefinition {
    def(key, name, "workflows", MetricUnit::Count, rise, breakdowns, filters, &[date_by], source)
}

pub fn built_in() -> Vec<OrderedMetricDefinition> {
    let mut out = Vec::new();

    let mut contacts_new = def(
        "contacts.new",
        "New Contacts",
        "contacts",
        MetricUnit::Count,
        true,
        &["source", "latestSource", "ownerId", "tags", "utmSource", "utmCampaign"],
        &["source", "latestSource", "ownerId", "tags", "utmSource", "utmCampaign"],
        &["createdAt"],
        MetricSource::Records(RecordSource { latest: names(&[("latestSource", "source")]), touch_fields: Some(touch_fields()), without_imported: true, ..records("contact", None) }),
    );
    contacts_new.source_model = Some(SourceModel { first: "source".into(), latest: "latestSource".into() });
    out.push(contacts_new);

    out.push(opportunity_records("opportunities.new", "New Opportunities", MetricUnit::Count, true, None));
    out.push(opportunity_records("opportunities.value", "Opportunity value", MetricUnit::Money, true, Some("value")));
    out.push(opportunity_records("opportunities.weighted-value", "Weighted value", MetricUnit::Money, true, Some("weightedValue")));
    let mut days_to_win = opportunity_records("opportunities.days-to-win", "Days to win, added up", MetricUnit::Count, false, Some("daysToWin"));
    days_to_win.date_by = strings(&["closedOn"]);
    out.push(days_to_win);

    let won_dims = ["source", "ownerId", "pipelineId", "tags"];
    let mut won_revenue = def(
        "opportunities.won-revenue",
        "Won revenue",
        "opportunities",
        MetricUnit::Money,
        true,
        &won_dims,
        &won_dims,
        &["closedOn"],
        MetricSource::Facts(FactSource {
            contact_fields: names(&[("firstSource", "source"), ("source", "source")]),
            latest: names(&[("latestSource", "source")]),
            record: record("opportunity", Some("value"), None),
            ..facts("won", sum("value"))
        }),
    );
    won_revenue.refs = refs(vec![("pipelineId", pipeline_ref())]);
    won_revenue.source_model = Some(SourceModel { first: "firstSource".into(), latest: "latestSource".into() });
    won_revenue.projections = Some(won_projections());
    out.push(won_revenue);

    let mut won = closed(
        "opportunities.won",
        "Won Opportunities",
        true,
        &CLOSED_DIMS,
        FactSource { filter_where: Some([("status".to_owned(), json!("won"))].into_iter().collect()), record: record("opportunity", None, None), ..facts("closed", Measure::Count) },
    );
    won.projections = Some(closed_projections());
    out.push(won);
    out.push(closed(
        "opportunities.lost",
        "Lost Opportunities",
        false,
        &["lostReason", "ownerId", "pipelineId"],
        FactSource {
            filter_where: Some([("status".to_owned(), json!("lost"))].into_iter().collect()),
            record: record("opportunity", None, Some(&["lostReason"])),
            ..facts("closed", Measure::Count)
        },
    ));
    let mut win_rate = closed("opportunities.win-rate", "Win rate", true, &CLOSED_DIMS, FactSource { record: record("opportunity", None, None), ..facts("closed", ratio("status", "won")) });
    win_rate.unit = MetricUnit::Ratio;
    out.push(win_rate);

    let mut net = paid(
        "payments.net",
        "Net sales",
        MetricUnit::Money,
        true,
        "day",
        MetricSource::Facts(FactSource { contact_fields: names(&[("firstSource", "source")]), latest: names(&[("latestSource", "source")]), ..facts("sale", sum("value")) }),
    );
    net.source_model = Some(SourceModel { first: "firstSource".into(), latest: "latestSource".into() });
    net.projections = Some(vec![counted("sale", "money", |d| {
        let mut pairs = sale_dims(d);
        pairs.push(("opportunityId", sv(d.get("opportunityId"))));
        Some(pairs)
    })]);
    out.push(net);
    let mut product_sales = sold("payments.product-sales", "Product sales", MetricUnit::Money, "value");
    product_sales.projections = Some(vec![counted("item-sold", "items", |d| Some(vec![("productId", sv(d.get("productId"))), ("quantity", nv(num_of(d.get("quantity")).unwrap_or(0.0)))]))]);
    out.push(product_sales);
    out.push(sold("payments.units-sold", "Units sold", MetricUnit::Count, "quantity"));
    let mut collected = paid("payments.collected", "Payments before refunds", MetricUnit::Money, true, "paidAt", MetricSource::Facts(facts("payment", sum("value"))));
    collected.projections = Some(payment_projections());
    out.push(collected);
    out.push(paid("payments.count", "Payments", MetricUnit::Count, true, "paidAt", MetricSource::Facts(facts("payment", Measure::Count))));
    let mut refunded = paid("payments.refunded", "Refunds", MetricUnit::Money, false, "refundedAt", MetricSource::Facts(facts("refund", sum("value"))));
    refunded.projections = Some(refund_projections());
    out.push(refunded);

    let mut received = def(
        "conversations.messages-received",
        "Messages received",
        "conversations",
        MetricUnit::Count,
        true,
        &["channel"],
        &["channel"],
        &["receivedAt"],
        facts_where("message", Measure::Count, &[("direction", json!("inbound"))]),
    );
    received.projections = Some(message_projections());
    out.push(received);
    out.push(def(
        "conversations.messages-sent",
        "Messages sent",
        "conversations",
        MetricUnit::Count,
        true,
        &["channel"],
        &["channel"],
        &["sentAt"],
        facts_where("message", Measure::Count, &[("direction", json!("outbound"))]),
    ));

    let with_status = ["status", "calendarId", "userId", "source"];
    let booking_filters = ["status", "calendarId", "userId", "source", "rescheduled"];
    let mut bookings = booking(
        "calendars.bookings",
        "Appointments",
        MetricUnit::Count,
        true,
        &["status", "calendarId", "userId", "source", "weekday"],
        &booking_filters,
        MetricSource::Facts(facts("booking", Measure::Count)),
        true,
    );
    bookings.projections = Some(booking_projections());
    out.push(bookings);
    out.push(booking(
        "calendars.unique-bookers",
        "Contacts with appointments",
        MetricUnit::Count,
        true,
        &["calendarId", "userId"],
        &booking_filters,
        MetricSource::Facts(facts("booking", Measure::Distinct("contact".into()))),
        true,
    ));
    let three = ["calendarId", "userId", "source"];
    out.push(booking(
        "calendars.show-rate",
        "Show rate",
        MetricUnit::Ratio,
        true,
        &three,
        &three,
        facts_where("booking", ratio("status", "showed"), &[("decided", json!(true))]),
        false,
    ));
    out.push(booking(
        "calendars.no-show-rate",
        "No-show rate",
        MetricUnit::Ratio,
        false,
        &three,
        &three,
        facts_where("booking", ratio("status", "no-show"), &[("decided", json!(true))]),
        false,
    ));
    let mut cancellations = booking("calendars.cancellations", "Cancelled appointments", MetricUnit::Count, false, &three, &three, MetricSource::Facts(facts(CANCELLED, Measure::Count)), false);
    cancellations.date_by = strings(&["cancelled"]);
    cancellations.projections = Some(cancelled_projections());
    out.push(cancellations);
    let moved = MetricSource::Facts(facts(MOVED, Measure::Distinct("bookingId".into())));
    let mut reschedules = booking("calendars.reschedules", "Rescheduled appointments", MetricUnit::Count, false, &with_status, &with_status, moved, true);
    reschedules.date_by = strings(&["rescheduled"]);
    reschedules.projections = Some(moved_projections());
    out.push(reschedules);

    let call_all = ["direction", "status", "source", "numberId", "userId", "contactId"];
    let mut calls = call("calls.count", "Calls", MetricUnit::Count, &call_all, &call_all, MetricSource::Facts(facts("call", Measure::Count)));
    calls.values = values(&[("status", &CALL_STATUSES), ("direction", &["inbound", "outbound"])]);
    calls.projections = Some(call_projections());
    out.push(calls);
    out.push(call(
        "calls.answer-rate",
        "Answer rate",
        MetricUnit::Ratio,
        &["source", "numberId", "userId"],
        &["source", "numberId", "userId"],
        facts_where("call", ratio("status", "answered"), &[("direction", json!("inbound"))]),
    ));
    let mut talk = call("calls.talk-seconds", "Talk time", MetricUnit::Seconds, &["direction", "source", "numberId", "userId"], &call_all, MetricSource::Facts(facts("call", sum("talkSeconds"))));
    talk.values = values(&[("status", &CALL_STATUSES), ("direction", &["inbound", "outbound"])]);
    out.push(talk);
    let mut answered = call(
        "calls.answered",
        "Answered calls",
        MetricUnit::Count,
        &["direction", "source", "numberId", "userId"],
        &["direction", "source", "numberId", "userId", "contactId"],
        facts_where("call", Measure::Count, &[("status", json!("answered"))]),
    );
    answered.values = values(&[("direction", &["inbound", "outbound"])]);
    out.push(answered);
    let mut average = call(
        "calls.average-talk-seconds",
        "Average talk time",
        MetricUnit::Seconds,
        &[],
        &["direction", "source", "numberId", "userId", "contactId"],
        formula(FormulaOp::Ratio, "calls.talk-seconds", "calls.answered", None),
    );
    average.values = values(&[("direction", &["inbound", "outbound"])]);
    out.push(average);
    out.push(call(
        "calls.first-time-callers",
        "First-time callers",
        MetricUnit::Count,
        &["source", "numberId"],
        &["source", "numberId", "userId"],
        facts_where("call", Measure::Distinct("contact".into()), &[("firstCall", json!(true))]),
    ));

    let mut views = site("sites.page-views", "Page views", MetricUnit::Count, &SITE_FIELDS, "viewedAt", site_facts("page-view", Measure::Count));
    views.projections = Some(page_projections());
    out.push(views);
    out.push(site("sites.unique-visitors", "Unique visitors", MetricUnit::Count, &SITE_FIELDS, "viewedAt", site_facts("page-view", Measure::Distinct("visitorId".into()))));
    out.push(site("sites.opt-ins", "Opt-ins", MetricUnit::Count, &SITE_FIELDS, "optedInAt", site_facts("opt-in", Measure::Count)));
    let mut orders = site("sites.orders", "Funnel orders", MetricUnit::Count, &SITE_FIELDS, "paidAt", MetricSource::Facts(FactSource { site_totals: true, filter_where: Some([("part".to_owned(), Value::Null)].into_iter().collect()), ..facts("funnel-sale", Measure::Count) }));
    orders.projections = Some(sale_projections());
    out.push(orders);
    out.push(site("sites.items-sold", "Funnel items sold", MetricUnit::Count, &SITE_FIELDS, "paidAt", site_facts("funnel-sale", sum("quantity"))));
    out.push(site("sites.sales", "Funnel sales", MetricUnit::Money, &SITE_FIELDS, "day", site_facts("funnel-sale", sum("value"))));
    let mut forms = def("sites.form-submissions", "Form submissions", "sites", MetricUnit::Count, true, &["formId"], &["formId"], &["submittedAt"], MetricSource::Facts(facts("form-submission", Measure::Count)));
    forms.projections = Some(form_projections());
    out.push(forms);
    out.push(site("sites.conversion-rate", "Conversion rate", MetricUnit::Ratio, &[], "viewedAt", formula(FormulaOp::Ratio, "sites.opt-ins", "sites.unique-visitors", None)));

    let mut spend = def("ads.spend", "Ad spend", "marketing", MetricUnit::Money, false, &AD_DIMS, &AD_DIMS, &["day"], MetricSource::Facts(facts("ad-spend", sum("value"))));
    spend.gaps = Some(ad_gaps());
    spend.projections = Some(ad_projections());
    out.push(spend);
    out.push(def("ads.cost-per-new-contact", "Cost per new Contact", "marketing", MetricUnit::Money, false, &[], &AD_DIMS, &["day"], formula(FormulaOp::Ratio, "ads.spend", "ads.new-contacts", None)));
    let mut new_contacts = def("ads.new-contacts", "New Contacts from ads", "marketing", MetricUnit::Count, true, &AD_DIMS, &AD_DIMS, &["day"], MetricSource::Facts(facts("ad-spend", sum("newContacts"))));
    new_contacts.gaps = Some(ad_gaps());
    out.push(new_contacts);
    out.push(ad_count("ads.impressions", "Ad impressions", "impressions"));
    out.push(ad_count("ads.clicks", "Ad clicks", "clicks"));
    out.push(ad_count("ads.results", "Ad results", "results"));
    out.push(ad_count("ads.leads", "Ad leads", "leads"));
    out.push(ad_count("ads.conversions", "Ad conversions", "conversions"));
    out.push(ad_ratio("ads.ctr", "Click-through rate", MetricUnit::Ratio, true, ["ads.clicks", "ads.impressions"], None));
    out.push(ad_ratio("ads.cpc", "Cost per click", MetricUnit::Money, false, ["ads.spend", "ads.clicks"], None));
    out.push(ad_ratio("ads.cost-per-lead", "Cost per lead", MetricUnit::Money, false, ["ads.spend", "ads.leads"], None));
    out.push(ad_ratio("ads.cost-per-conversion", "Cost per conversion", MetricUnit::Money, false, ["ads.spend", "ads.conversions"], None));
    out.push(ad_ratio("ads.conversion-rate", "Conversion rate", MetricUnit::Ratio, true, ["ads.conversions", "ads.clicks"], None));
    out.push(ad_ratio("ads.cost-per-result", "Cost per result", MetricUnit::Money, false, ["ads.spend", "ads.results"], None));
    out.push(ad_ratio("ads.cpm", "Cost per 1,000 impressions", MetricUnit::Money, false, ["ads.spend", "ads.impressions"], Some(1000.0)));
    out.push(ad_sales("ads.won-revenue", "Won revenue from ads", true, true));
    out.push(ad_sales("ads.won-sales", "Buyers with a won Opportunity from ads", false, true));
    out.push(ad_sales("ads.payments", "Net sales from ads", true, false));
    out.push(ad_sales("ads.payment-sales", "Buyers who paid beyond a won Opportunity from ads", false, false));
    out.push(ad_formula("ads.revenue", "Ad revenue", MetricUnit::Money, true, FormulaOp::Sum, ["ads.won-revenue", "ads.payments"]));
    out.push(ad_formula("ads.sales", "Buyers from ads", MetricUnit::Count, true, FormulaOp::Sum, ["ads.won-sales", "ads.payment-sales"]));
    out.push(ad_formula("ads.revenue-after-spend", "Ad revenue after spend", MetricUnit::Money, true, FormulaOp::Difference, ["ads.revenue", "ads.spend"]));
    out.push(ad_formula("ads.roi", "ROI", MetricUnit::Ratio, true, FormulaOp::Ratio, ["ads.revenue-after-spend", "ads.spend"]));
    out.push(ad_formula("ads.cost-per-sale", "Cost per buyer", MetricUnit::Money, false, FormulaOp::Ratio, ["ads.spend", "ads.sales"]));

    let mut workflows = workflow("workflows.count", "Workflows", true, &["status"], &["status"], "created", MetricSource::Facts(facts("workflow", Measure::Count)));
    workflows.values = values(&[("status", &WORKFLOW_STATUSES)]);
    workflows.projections = Some(workflow_projections());
    out.push(workflows);
    out.push(workflow("workflows.published", "Published workflows", true, &[], &[], "created", facts_where("workflow", Measure::Count, &[("status", json!("published"))])));
    let mut enrollments = workflow(
        "workflows.enrollments",
        "Enrollments",
        true,
        &["workflowId", "startedBy", "triggerId"],
        &["workflowId", "startedBy", "triggerId"],
        "started",
        MetricSource::Facts(facts("workflow-enrollment", Measure::Count)),
    );
    enrollments.breakdown_names = names(&[("workflowId", "Workflow"), ("startedBy", "Started by"), ("triggerId", "Trigger")]);
    enrollments.projections = Some(enrollment_projections());
    out.push(enrollments);
    let mut with_errors =
        workflow("workflows.with-errors", "Workflows with errors", false, &["outcome"], &["workflowId", "outcome"], "erred", MetricSource::Facts(facts("workflow-step-error", Measure::Distinct("workflowId".into()))));
    with_errors.values = values(&[("outcome", &["failed", "stopped"])]);
    with_errors.projections = Some(step_error_projections());
    out.push(with_errors);
    let mut step_errors = workflow(
        "workflows.step-errors",
        "Step errors",
        false,
        &["workflowId", "stepId", "outcome"],
        &["workflowId", "stepId", "outcome"],
        "erred",
        MetricSource::Facts(facts("workflow-step-error", Measure::Count)),
    );
    step_errors.values = values(&[("outcome", &["failed", "stopped"])]);
    step_errors.breakdown_names = names(&[("workflowId", "Workflow"), ("stepId", "Step"), ("outcome", "Outcome")]);
    out.push(step_errors);
    let mut attempts = workflow(
        "workflows.trigger-attempts",
        "Trigger attempts",
        true,
        &["triggerKind", "workflowId", "matched", "reason"],
        &["triggerKind", "workflowId", "matched", "reason"],
        "tried",
        MetricSource::Facts(facts("workflow-trigger-try", Measure::Count)),
    );
    attempts.breakdown_names = names(&[("triggerKind", "Trigger"), ("workflowId", "Workflow"), ("matched", "Matched"), ("reason", "Why not")]);
    attempts.projections = Some(trigger_try_projections());
    out.push(attempts);
    let mut matched = workflow(
        "workflows.trigger-matched",
        "Matched trigger attempts",
        true,
        &["triggerKind", "workflowId"],
        &["triggerKind", "workflowId"],
        "tried",
        facts_where("workflow-trigger-try", Measure::Count, &[("matched", json!(true))]),
    );
    matched.breakdown_names = names(&[("triggerKind", "Trigger"), ("workflowId", "Workflow")]);
    out.push(matched);
    let mut unmatched = workflow(
        "workflows.trigger-unmatched",
        "Unmatched trigger attempts",
        false,
        &["triggerKind", "workflowId", "reason"],
        &["triggerKind", "workflowId", "reason"],
        "tried",
        facts_where("workflow-trigger-try", Measure::Count, &[("matched", json!(false))]),
    );
    unmatched.breakdown_names = names(&[("triggerKind", "Trigger"), ("workflowId", "Workflow"), ("reason", "Why not")]);
    out.push(unmatched);
    out
}

pub type Registry = IndexMap<String, OrderedMetricDefinition>;

pub fn create_registry(metrics: impl IntoIterator<Item = OrderedMetricDefinition>) -> Registry {
    let mut out = IndexMap::new();
    for def in metrics {
        out.insert(def.key.clone(), def);
    }
    out
}

pub fn projections_of(registry: &Registry) -> IndexMap<String, Vec<Projection>> {
    let mut out: IndexMap<String, Vec<Projection>> = IndexMap::new();
    for def in registry.values() {
        for p in def.projections.iter().flatten() {
            out.entry(p.event.clone()).or_default().push(p.clone());
        }
    }
    out
}
