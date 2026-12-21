// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::seams::engine::{HOOK_EVENT, RECORDS_CHANGED};
use serde_json::{Value, json};

use crate::js::Obj;

pub const CATALOGUE_VERSION: &str = "2026-11-06.1";

#[derive(Clone, Debug)]
pub enum FactSight {
    Plain,
    FieldKeyed,
    Fields(Vec<&'static str>),
    FieldOf(&'static str),
    Record { record: &'static str, id_fact: &'static str, fields: Vec<&'static str> },
    Module(&'static str),
}

#[derive(Clone, Debug)]
pub struct FactSpec {
    pub name: &'static str,
    pub type_: &'static str,
    pub sight: FactSight,
}

#[derive(Clone, Debug)]
pub struct OptionSpec {
    pub name: &'static str,
    pub type_: &'static str,
    pub required: bool,
}

pub struct EventRef<'a> {
    pub record_id: Option<&'a str>,
    pub record_kind: Option<&'a str>,
}

pub type ReadFn = Arc<dyn Fn(&Obj, &EventRef) -> Value + Send + Sync>;

#[derive(Clone)]
pub enum Read {
    Key(&'static str),
    Keys(Vec<&'static str>),
    Fn(ReadFn),
}

#[derive(Clone)]
pub enum Fact {
    Key(&'static str),
    Map(Vec<(&'static str, Read)>),
}

pub type When = Arc<dyn Fn(&Obj) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Fires {
    pub event: &'static str,
    pub on: &'static str,
    pub only: Option<Vec<Fact>>,
    pub plus: Option<Vec<Fact>>,
    pub when: Option<When>,
}

#[derive(Clone)]
pub enum Source {
    Event(&'static str),
    Fires(Fires),
}

impl Source {
    pub fn event(&self) -> &'static str {
        match self {
            Source::Event(e) => e,
            Source::Fires(f) => f.event,
        }
    }
}

#[derive(Clone)]
pub struct TriggerSpec {
    pub kind: &'static str,
    pub module: &'static str,
    pub description: &'static str,
    pub facts: Vec<FactSpec>,
    pub options: Vec<OptionSpec>,
    pub no_record: bool,
    pub seen_in: Option<&'static str>,
    pub from: Vec<Source>,
}

fn f(name: &'static str, type_: &'static str, sight: FactSight) -> FactSpec {
    FactSpec { name, type_, sight }
}
fn fp(name: &'static str, type_: &'static str) -> FactSpec {
    f(name, type_, FactSight::Plain)
}
fn o(name: &'static str, type_: &'static str) -> OptionSpec {
    OptionSpec { name, type_, required: false }
}
fn req(name: &'static str, type_: &'static str) -> OptionSpec {
    OptionSpec { name, type_, required: true }
}
fn word(name: &'static str) -> FactSpec {
    f(name, "text", FactSight::Plain)
}
fn actor() -> Vec<FactSpec> {
    vec![fp("actor", "object")]
}
fn fields(list: &[&'static str]) -> FactSight {
    FactSight::Fields(list.to_vec())
}
fn module_sight(name: &'static str) -> FactSight {
    FactSight::Module(name)
}

fn contact_facts() -> Vec<FactSpec> {
    vec![
        f("email", "text", fields(&["email"])),
        f("phone", "text", fields(&["phone"])),
        f("firstName", "text", fields(&["firstName"])),
        f("lastName", "text", fields(&["lastName"])),
        f("name", "text", fields(&["firstName", "lastName"])),
        f("source", "text", fields(&["source"])),
    ]
}

fn answers() -> FactSpec {
    f("answers", "object", FactSight::FieldKeyed)
}

fn ticket_facts() -> Vec<FactSpec> {
    vec![fp("ticketId", "id"), fp("conversationId", "id"), word("status"), word("priority"), fp("assigneeId", "id")]
}

pub static OPTION_VALUES: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    BTreeMap::from([
        ("ticket-status", vec!["open", "waiting", "solved", "closed"]),
        ("ticket-priority", vec!["low", "normal", "high", "urgent"]),
        ("sla-target", vec!["response", "resolution"]),
        ("booking-item", vec!["appointment", "service", "rental"]),
        ("call-type", vec!["human", "ai"]),
        ("handoff-outcome", vec!["person", "waiting", "agent", "ticket"]),
        ("subscription-change", vec!["created", "ended", "unpaid", "recovered", "moved"]),
        ("email-event", vec!["delivered", "bounced", "complained"]),
        ("invoice-change", vec!["sent", "partly-paid", "overdue", "voided", "viewed"]),
        ("estimate-change", vec!["sent", "viewed", "accepted", "declined"]),
        ("score-crossing", vec!["above", "below"]),
        ("prospect-source", vec!["manual", "provider"]),
    ])
});

fn seen_in(module: &str) -> Option<&'static str> {
    Some(match module {
        "contacts" => "contacts",
        "tasks" => "tasks",
        "conversations" => "conversations",
        "opportunities" => "opportunities",
        "calendars" => "calendars",
        "payments" => "payments",
        "email" => "email",
        "marketing" => "marketing",
        "phone" => "phone",
        "memberships" => "memberships",
        "affiliates" => "marketing",
        "ai" => "ai",
        "reputation" => "reputation",
        _ => return None,
    })
}

fn t(kind: &'static str, module: &'static str, description: &'static str, facts: Vec<FactSpec>, options: Vec<OptionSpec>, from: Vec<Source>) -> TriggerSpec {
    let no_record = from.iter().any(|s| matches!(s, Source::Fires(f) if f.on == "none"));
    TriggerSpec { kind, module, description, facts, options, no_record, seen_in: seen_in(module), from }
}

pub const CAMPAIGN_APPROVED: &str = "marketing.campaign.approved";
pub const CAMPAIGN_REJECTED: &str = "marketing.campaign.rejected";

fn ev(event: &'static str) -> Source {
    Source::Event(event)
}
fn fires(event: &'static str, on: &'static str) -> Fires {
    Fires { event, on, only: None, plus: None, when: None }
}
fn on(event: &'static str, on_: &'static str) -> Source {
    Source::Fires(fires(event, on_))
}
fn only(event: &'static str, on_: &'static str, facts: Vec<Fact>) -> Source {
    Source::Fires(Fires { only: Some(facts), ..fires(event, on_) })
}
fn plus(event: &'static str, on_: &'static str, facts: Vec<Fact>) -> Source {
    Source::Fires(Fires { plus: Some(facts), ..fires(event, on_) })
}
fn when(source: Source, test: impl Fn(&Obj) -> bool + Send + Sync + 'static) -> Source {
    match source {
        Source::Fires(fires) => Source::Fires(Fires { when: Some(Arc::new(test)), ..fires }),
        other => other,
    }
}
fn k(name: &'static str) -> Fact {
    Fact::Key(name)
}
fn m(entries: Vec<(&'static str, Read)>) -> Fact {
    Fact::Map(entries)
}
fn key(name: &'static str) -> Read {
    Read::Key(name)
}
fn read(f: impl Fn(&Obj, &EventRef) -> Value + Send + Sync + 'static) -> Read {
    Read::Fn(Arc::new(f))
}
fn is(value: Value) -> Read {
    read(move |_, _| value.clone())
}
fn or_record(name: &'static str) -> Read {
    read(move |data, event| match data.get(name) {
        Some(v) if !v.is_null() => v.clone(),
        _ => event.record_id.map_or(Value::Null, |id| Value::String(id.to_owned())),
    })
}
fn group_id() -> Fact {
    m(vec![("groupId", Read::Keys(vec!["groupId", "communityId"]))])
}
fn created(event: &'static str) -> Source {
    plus(event, "record", vec![m(vec![("kind", read(|_, e| e.record_kind.map_or(Value::Null, |k| Value::String(k.to_owned()))))])])
}
fn subscription(event: &'static str, change: &'static str, moved_to_id: Read, when_: Option<When>) -> Source {
    Source::Fires(Fires {
        when: when_,
        only: Some(vec![m(vec![("subscriptionId", or_record("subscriptionId")), ("change", is(json!(change))), ("movedToId", moved_to_id)])]),
        ..fires(event, "contact")
    })
}

fn payments_words(name: &'static str) -> FactSpec {
    f(name, "text", module_sight("payments"))
}
fn coupon_facts() -> Vec<FactSpec> {
    vec![f("couponId", "id", module_sight("payments")), f("productIds", "list", module_sight("payments"))]
}
fn coupon_use() -> Vec<FactSpec> {
    vec![
        fp("orderId", "id"),
        fp("subscriptionId", "id"),
        f("redemptions", "number", module_sight("payments")),
        f("maxRedemptions", "number", module_sight("payments")),
        f("amount", "money", module_sight("payments")),
    ]
}

pub static UNTRUSTED_FACTS: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| BTreeMap::from([("website.event", vec!["event", "url", "path", "host", "properties"])]));

pub fn untrusted_field(kinds: &[String], name: &str) -> bool {
    let untrusted: Vec<&str> = kinds.iter().flat_map(|kind| UNTRUSTED_FACTS.get(kind.as_str()).cloned().unwrap_or_default()).collect();
    if untrusted.is_empty() {
        return false;
    }
    if name == "trigger" {
        return true;
    }
    name.strip_prefix("trigger.").is_some_and(|rest| untrusted.contains(&rest.split('.').next().unwrap_or("")))
}

fn cat<T>(parts: Vec<Vec<T>>) -> Vec<T> {
    parts.into_iter().flatten().collect()
}

fn is_nonempty_string(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !s.is_empty())
}

pub static TRIGGER_CATALOGUE: LazyLock<Vec<TriggerSpec>> = LazyLock::new(|| {
    vec![
        t("contact.created", "contacts", "A Contact is added", cat(vec![actor(), contact_facts()]), vec![], vec![ev("contacts.created")]),
        t(
            "record.created",
            "records",
            "A Contact, Company, Opportunity or custom object of the chosen kind is added",
            cat(vec![actor(), vec![word("kind")], contact_facts(), vec![f("domain", "text", fields(&["domain"]))]]),
            vec![req("kind", "record-kind")],
            vec![
                ev("contacts.created"),
                created("companies.created"),
                created("opportunities.created"),
                created("custom-objects.records.created"),
                ev("tickets.opened"),
                ev("tasks.created"),
                created("projects.created"),
            ],
        ),
        t(
            "record.field-changed",
            "records",
            "A field of a Contact, Company, Opportunity or custom object changes",
            cat(vec![actor(), vec![word("field"), f("from", "text", FactSight::FieldOf("field")), f("to", "text", FactSight::FieldOf("field"))]]),
            vec![o("kind", "record-kind"), req("field", "field"), o("to", "text")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t("tag.added", "records", "A tag is added to a Contact, Company, Opportunity or custom object", cat(vec![actor(), vec![word("tag")]]), vec![req("tag", "tag")], vec![ev(RECORDS_CHANGED)]),
        t("tag.removed", "records", "A tag is taken off a Contact, Company, Opportunity or custom object", cat(vec![actor(), vec![word("tag")]]), vec![req("tag", "tag")], vec![ev(RECORDS_CHANGED)]),
        t(
            "dnd.changed",
            "contacts",
            "Do Not Disturb is turned on or off",
            cat(vec![actor(), vec![word("channel"), fp("on", "boolean")]]),
            vec![o("channel", "channel"), o("on", "boolean")],
            vec![ev("contacts.dnd.changed")],
        ),
        t(
            "engagement-score.changed",
            "contacts",
            "A Contact's engagement score changes",
            cat(vec![
                actor(),
                vec![
                    f("from", "number", fields(&["engagementScore"])),
                    f("to", "number", fields(&["engagementScore"])),
                    f("change", "number", fields(&["engagementScore"])),
                ],
            ]),
            vec![o("crosses", "score-crossing"), o("threshold", "number")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "note.added",
            "records",
            "A note is added to a Contact, Company, Opportunity or custom object",
            cat(vec![actor(), vec![f("body", "text", module_sight("notes")), fp("noteId", "id")]]),
            vec![],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "note.changed",
            "records",
            "A note's text on a Contact, Company, Opportunity or custom object is changed",
            cat(vec![actor(), vec![f("body", "text", module_sight("notes")), fp("noteId", "id")]]),
            vec![],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "task.completed",
            "tasks",
            "A Task is completed",
            cat(vec![actor(), vec![fp("taskId", "id"), f("title", "text", FactSight::Record { record: "task", id_fact: "taskId", fields: vec!["title"] })]]),
            vec![],
            vec![ev("tasks.completed")],
        ),
        t(
            "task.added",
            "tasks",
            "A Task is added about a Contact",
            cat(vec![actor(), vec![fp("taskId", "id"), fp("projectId", "id"), fp("parentId", "id")]]),
            vec![],
            vec![ev("tasks.created")],
        ),
        t(
            "task.due",
            "tasks",
            "A Task falls due",
            vec![fp("taskId", "id"), f("title", "text", fields(&["title"])), f("dueAt", "date", fields(&["dueAt"]))],
            vec![req("offsetMinutes", "integer")],
            vec![ev(RECORDS_CHANGED), ev("tasks.created")],
        ),
        t(
            "record.date",
            "records",
            "A date in a field comes round, such as a birthday",
            vec![word("field"), f("date", "date", FactSight::FieldOf("field"))],
            vec![req("field", "date-field"), req("offsetDays", "integer"), req("at", "time"), req("yearly", "boolean")],
            vec![ev(RECORDS_CHANGED), ev("contacts.created")],
        ),
        t(
            "message.received",
            "conversations",
            "A message comes in",
            vec![word("channel"), fp("channelAccountId", "id"), f("body", "text", module_sight("conversations")), fp("messageId", "id")],
            vec![o("channel", "channel"), o("channelAccountId", "id"), o("match", "match")],
            vec![on("conversations.message.received", "contact")],
        ),
        t(
            "message.user-replied",
            "conversations",
            "A User replies in a conversation",
            cat(vec![actor(), vec![word("channel"), f("body", "text", module_sight("conversations"))]]),
            vec![],
            vec![ev("conversations.message.sent")],
        ),
        t(
            "message.failed",
            "conversations",
            "A message could not be delivered",
            vec![word("channel"), word("reason"), fp("messageId", "id")],
            vec![o("channel", "channel")],
            vec![when(plus("conversations.message.status", "contact", vec![m(vec![("reason", Read::Keys(vec!["errorCode", "reason"]))])]), |data| {
                data.get("status").and_then(Value::as_str) == Some("failed")
            })],
        ),
        t("ticket.opened", "conversations", "A Ticket opens", cat(vec![actor(), ticket_facts()]), vec![o("priority", "ticket-priority")], vec![ev("tickets.opened")]),
        t(
            "ticket.status-changed",
            "conversations",
            "A Ticket's status changes",
            cat(vec![actor(), ticket_facts(), vec![word("from")]]),
            vec![o("status", "ticket-status")],
            vec![on("tickets.status-changed", "record")],
        ),
        t(
            "ticket.priority-changed",
            "conversations",
            "A Ticket's priority changes",
            cat(vec![actor(), ticket_facts(), vec![word("from")]]),
            vec![o("priority", "ticket-priority")],
            vec![on("tickets.priority-changed", "record")],
        ),
        t(
            "ticket.assigned",
            "conversations",
            "A Ticket is assigned",
            cat(vec![actor(), ticket_facts(), vec![fp("from", "id")]]),
            vec![o("assigneeId", "id")],
            vec![on("tickets.assigned", "record")],
        ),
        t(
            "ticket.sla-missed",
            "conversations",
            "A Ticket misses an SLA target",
            cat(vec![ticket_facts(), vec![word("target"), fp("dueAt", "date")]]),
            vec![o("target", "sla-target")],
            vec![on("tickets.sla-missed", "record")],
        ),
        t(
            "ticket.sla-warning",
            "conversations",
            "A Ticket nears an SLA target",
            vec![fp("ticketId", "id"), fp("conversationId", "id"), word("target"), fp("dueAt", "date")],
            vec![o("target", "sla-target")],
            vec![on("tickets.sla-warning", "record")],
        ),
        t(
            "opportunity.stage-entered",
            "opportunities",
            "An Opportunity enters a stage",
            cat(vec![actor(), vec![fp("pipelineId", "id"), fp("stageId", "id"), fp("value", "money")]]),
            vec![req("pipelineId", "id"), req("stageId", "id")],
            vec![on("opportunities.stage-changed", "record")],
        ),
        t(
            "opportunity.status-changed",
            "opportunities",
            "An Opportunity's status changes",
            cat(vec![actor(), vec![fp("pipelineId", "id"), word("status"), fp("value", "money")]]),
            vec![o("pipelineId", "id"), req("status", "opportunity-status")],
            vec![on("opportunities.status-changed", "record")],
        ),
        t(
            "opportunity.stale",
            "opportunities",
            "An Opportunity stays in a stage for days",
            vec![fp("opportunityId", "id"), fp("pipelineId", "id"), fp("stageId", "id"), fp("days", "number")],
            vec![req("pipelineId", "id"), req("stageId", "id"), req("days", "integer")],
            vec![ev(RECORDS_CHANGED), ev("opportunities.created"), ev("opportunities.stage-changed"), ev("opportunities.status-changed")],
        ),
        t(
            "appointment.booked",
            "calendars",
            "An appointment is booked",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), fp("start", "date"), fp("end", "date"), word("itemKind")],
            vec![o("calendarId", "id"), o("itemKind", "booking-item")],
            vec![on("calendars.booking.created", "contact")],
        ),
        t(
            "appointment.status-changed",
            "calendars",
            "An appointment's status changes",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), word("status")],
            vec![o("calendarId", "id"), req("status", "appointment-status")],
            vec![on("calendars.booking.status-changed", "contact")],
        ),
        t(
            "appointment.cancelled",
            "calendars",
            "An appointment is cancelled",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), f("reason", "text", module_sight("calendars"))],
            vec![o("calendarId", "id")],
            vec![on("calendars.booking.cancelled", "contact")],
        ),
        t(
            "appointment.rescheduled",
            "calendars",
            "An appointment is rescheduled",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), fp("start", "date"), fp("end", "date"), fp("previousStart", "date")],
            vec![o("calendarId", "id")],
            vec![on("calendars.booking.rescheduled", "contact")],
        ),
        t(
            "form.submitted",
            "sites",
            "A form is submitted",
            vec![fp("formId", "id"), answers(), word("page"), fp("termsAccepted", "boolean")],
            vec![o("formId", "id"), o("termsRequired", "boolean")],
            vec![ev("sites.form.submitted")],
        ),
        t("survey.answered", "sites", "A survey is answered", vec![fp("surveyId", "id"), answers()], vec![req("surveyId", "id")], vec![ev("sites.form.submitted")]),
        t(
            "quiz.scored",
            "sites",
            "A quiz is scored",
            vec![fp("quizId", "id"), fp("score", "number"), answers()],
            vec![req("quizId", "id"), req("minScore", "number")],
            vec![ev("sites.form.submitted")],
        ),
        t(
            "invoice.paid",
            "payments",
            "An invoice is paid",
            vec![fp("invoiceId", "id"), fp("amount", "money"), word("currency"), f("productIds", "list", FactSight::Plain)],
            vec![o("productId", "id")],
            vec![on("payments.invoice.paid", "contact")],
        ),
        t(
            "subscription.payment-failed",
            "payments",
            "A subscription payment fails",
            vec![fp("subscriptionId", "id"), fp("amount", "money"), word("reason")],
            vec![],
            vec![plus("payments.subscription.payment-failed", "contact", vec![k("subscriptionId"), k("reason")])],
        ),
        t(
            "payment.received",
            "payments",
            "A payment is received",
            vec![fp("paymentId", "id"), fp("amount", "money"), word("currency")],
            vec![],
            vec![only("payments.payment.succeeded", "contact", vec![m(vec![("paymentId", or_record("paymentId")), ("amount", key("amountMicros"))]), k("currency"), k("paidAt")])],
        ),
        t(
            "invoice.payment-failed",
            "payments",
            "An invoice's autopay fails",
            vec![fp("invoiceId", "id")],
            vec![],
            vec![only("payments.invoice.payment-failed", "contact", vec![m(vec![("invoiceId", or_record("invoiceId"))])])],
        ),
        t(
            "invoice.changed",
            "payments",
            "An invoice is sent, part paid, overdue, voided or viewed",
            vec![f("invoiceId", "id", module_sight("payments")), word("change"), f("amount", "money", module_sight("payments")), f("amountDue", "money", module_sight("payments"))],
            vec![req("change", "invoice-change"), o("productId", "id")],
            vec![ev("payments.invoice.sent"), ev("payments.invoice.partly-paid"), ev("payments.invoice.overdue"), ev("payments.invoice.voided"), ev("payments.invoice.viewed")],
        ),
        t(
            "estimate.changed",
            "payments",
            "An estimate is sent, viewed, accepted or declined",
            vec![f("estimateId", "id", module_sight("payments")), word("change"), f("amount", "money", module_sight("payments"))],
            vec![req("change", "estimate-change"), o("productId", "id")],
            vec![ev("payments.estimate.sent"), ev("payments.estimate.viewed"), ev("payments.estimate.accepted"), ev("payments.estimate.declined")],
        ),
        t(
            "subscription.changed",
            "payments",
            "A subscription starts, ends, recovers or moves",
            vec![fp("subscriptionId", "id"), word("change"), fp("movedToId", "id")],
            vec![req("change", "subscription-change")],
            vec![
                subscription("payments.subscription.created", "created", is(Value::Null), None),
                subscription("payments.subscription.ended", "ended", is(Value::Null), Some(Arc::new(|data: &Obj| !is_nonempty_string(data.get("movedToId"))))),
                subscription("payments.subscription.cancelled-unpaid", "unpaid", is(Value::Null), None),
                subscription("payments.subscription.recovered", "recovered", is(Value::Null), None),
                subscription("payments.subscription.moved", "moved", key("movedToId"), None),
            ],
        ),
        t("refund.made", "payments", "A refund is made", vec![fp("refundId", "id"), fp("amount", "money")], vec![], vec![on("payments.refund.made", "contact")]),
        t(
            "coupon.redeemed",
            "payments",
            "A coupon is redeemed",
            cat(vec![vec![word("code")], coupon_facts(), coupon_use()]),
            vec![req("code", "text"), o("productId", "id")],
            vec![on("payments.coupon.redeemed", "contact")],
        ),
        t(
            "coupon.exhausted",
            "payments",
            "A coupon reaches its redemption limit",
            cat(vec![vec![payments_words("code")], coupon_facts(), coupon_use()]),
            vec![o("code", "text"), o("productId", "id")],
            vec![on("payments.coupon.exhausted", "contact-or-none")],
        ),
        t(
            "coupon.expired",
            "payments",
            "A coupon reaches its end date",
            cat(vec![vec![payments_words("code")], coupon_facts(), vec![fp("endsAt", "date")]]),
            vec![o("code", "text"), o("productId", "id")],
            vec![on("payments.coupon.expired", "none")],
        ),
        t(
            "inbound-webhook",
            "workflows",
            "Another app sends data to this trigger's web address",
            vec![f("body", "object", FactSight::Plain), f("headers", "object", FactSight::Plain)],
            vec![req("mapping", "mapping"), req("keep", "list"), req("mayAddContacts", "boolean"), req("requireSignature", "boolean")],
            vec![ev(HOOK_EVENT)],
        ),
        t(
            "schedule",
            "workflows",
            "On a schedule, for everyone on a smart list",
            vec![fp("runAt", "date")],
            vec![req("every", "schedule"), o("date", "date"), o("days", "weekdays"), req("at", "time"), req("smartListId", "id")],
            vec![],
        ),
        t(
            "email.clicked",
            "email",
            "A link in an email is clicked",
            vec![fp("templateId", "id"), word("link"), fp("messageId", "id")],
            vec![o("templateId", "id"), o("link", "text")],
            vec![ev("email.clicked")],
        ),
        t("email.opened", "email", "An email is opened", vec![fp("messageId", "id"), fp("human", "boolean")], vec![o("humanOnly", "boolean")], vec![ev("email.opened")]),
        t(
            "email.unsubscribed",
            "email",
            "A Contact unsubscribes from email",
            vec![fp("messageId", "id")],
            vec![],
            vec![only("email.unsubscribed", "contact", vec![k("emailId"), k("messageId"), k("method"), k("suppressionId")])],
        ),
        t(
            "email.event",
            "email",
            "An email is delivered, bounces or is marked as spam",
            vec![fp("messageId", "id"), word("event"), word("bounce"), fp("permanent", "boolean")],
            vec![req("event", "email-event"), o("permanentOnly", "boolean")],
            vec![
                only(
                    "email.delivered",
                    "contact",
                    vec![m(vec![("event", is(json!("delivered")))]), k("emailId"), k("messageId"), k("templateId"), m(vec![("bounce", is(Value::Null)), ("permanent", is(Value::Null))])],
                ),
                ev("email-events.recorded"),
            ],
        ),
        t(
            "trigger-link.clicked",
            "marketing",
            "A trigger link is clicked",
            vec![fp("linkId", "id"), word("url")],
            vec![req("linkId", "id")],
            vec![on("links.trigger-link.clicked", "contact")],
        ),
        t(
            "call.ended",
            "phone",
            "A call ends",
            vec![word("direction"), word("outcome"), fp("seconds", "number"), fp("channelAccountId", "id"), fp("callId", "id"), word("callType"), fp("agentId", "id")],
            vec![o("direction", "direction"), o("outcome", "call-outcome"), o("minSeconds", "integer"), o("channelAccountId", "id"), o("callType", "call-type"), o("agentId", "id")],
            vec![plus(
                "calls.ended",
                "contact",
                vec![
                    m(vec![
                        ("outcome", read(|data, _| data.get("status").cloned().unwrap_or(Value::Null))),
                        ("seconds", read(|data, _| match data.get("talkSeconds") {
                            Some(v) if !v.is_null() => v.clone(),
                            _ => json!(0),
                        })),
                        ("channelAccountId", key("numberId")),
                        ("callType", read(|data, _| match data.get("callType") {
                            Some(v) if !v.is_null() => v.clone(),
                            _ => json!("human"),
                        })),
                    ]),
                    k("agentId"),
                ],
            )],
        ),
        t(
            "call.transcript-ready",
            "phone",
            "A call's transcript is ready",
            vec![fp("callId", "id"), f("transcript", "text", module_sight("conversations"))],
            vec![],
            vec![on("calls.transcript-ready", "contact")],
        ),
        t(
            "ai-agent.handed-off",
            "ai",
            "An AI agent hands a conversation off",
            vec![fp("agentId", "id"), fp("conversationId", "id"), word("outcome"), fp("toAgentId", "id"), fp("ticketId", "id"), fp("assigneeId", "id")],
            vec![o("agentId", "id"), o("outcome", "handoff-outcome")],
            vec![only(
                "live-ai-agents.handed-off",
                "contact",
                vec![
                    k("agentId"),
                    k("conversationId"),
                    k("outcome"),
                    m(vec![(
                        "toAgentId",
                        read(|data, _| {
                            if data.get("outcome").and_then(Value::as_str) == Some("agent") {
                                match data.get("to") {
                                    Some(v) if !v.is_null() => v.clone(),
                                    _ => Value::Null,
                                }
                            } else {
                                Value::Null
                            }
                        }),
                    )]),
                    k("ticketId"),
                    k("assigneeId"),
                ],
            )],
        ),
        t(
            "ai-agent.followed-up",
            "ai",
            "An AI agent follows up a quiet conversation",
            vec![fp("agentId", "id"), fp("conversationId", "id"), fp("followUp", "number")],
            vec![o("agentId", "id")],
            vec![only("live-ai-agents.followed-up", "contact", vec![k("agentId"), k("conversationId"), k("followUp")])],
        ),
        t(
            "document.viewed",
            "payments",
            "A recipient opens a document",
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title")],
            vec![o("templateId", "id")],
            vec![on("payments.document.viewed", "contact")],
        ),
        t(
            "document.signed",
            "payments",
            "A recipient signs a document",
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title")],
            vec![o("templateId", "id")],
            vec![on("payments.document.signed", "contact")],
        ),
        t(
            "document.completed",
            "payments",
            "Everyone has signed a document",
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title")],
            vec![o("templateId", "id")],
            vec![ev("payments.document.completed")],
        ),
        t(
            "document.declined",
            "payments",
            "A recipient declines a document",
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title"), payments_words("reason")],
            vec![o("templateId", "id")],
            vec![on("payments.document.declined", "contact")],
        ),
        t(
            "order.placed",
            "payments",
            "An order is placed",
            vec![fp("orderId", "id"), fp("amount", "money"), f("productIds", "list", FactSight::Plain)],
            vec![o("productId", "id")],
            vec![on("payments.order.placed", "contact")],
        ),
        t("order.fulfilled", "payments", "An order is fulfilled", vec![fp("orderId", "id")], vec![], vec![on("payments.order.fulfilled", "contact")]),
        t(
            "product-review.submitted",
            "payments",
            "A product review is submitted",
            vec![fp("reviewId", "id"), fp("productId", "id"), fp("orderId", "id"), fp("rating", "number"), fp("verified", "boolean")],
            vec![o("minRating", "integer"), o("maxRating", "integer"), o("productId", "id"), o("verifiedOnly", "boolean")],
            vec![only(
                "payments.product-review.submitted",
                "contact",
                vec![
                    m(vec![("reviewId", or_record("reviewId"))]),
                    k("productId"),
                    k("orderId"),
                    k("rating"),
                    m(vec![("verified", read(|data, _| Value::Bool(data.get("verified") == Some(&Value::Bool(true)))))]),
                ],
            )],
        ),
        t(
            "checkout.abandoned",
            "payments",
            "A checkout is left unfinished",
            vec![fp("checkoutId", "id"), fp("amount", "money")],
            vec![req("afterMinutes", "integer")],
            vec![
                only(
                    "payments.checkout.abandoned",
                    "contact",
                    vec![
                        m(vec![("checkoutId", or_record("checkoutId"))]),
                        k("amount"),
                        m(vec![("priceIds", read(|data, _| match data.get("priceIds") {
                            Some(v) if !v.is_null() => v.clone(),
                            _ => json!([]),
                        }))]),
                    ],
                ),
                ev("payments.order.placed"),
            ],
        ),
        t("page.viewed", "sites", "A page is viewed", vec![word("path"), word("url")], vec![req("path", "text")], vec![ev("sites.page.viewed")]),
        t("cart.added", "sites", "A product is added to a cart", vec![fp("productId", "id")], vec![o("productId", "id")], vec![on("sites.cart.added", "contact")]),
        t(
            "product.viewed",
            "sites",
            "A product is viewed",
            vec![fp("productId", "id"), word("url")],
            vec![o("productId", "id")],
            vec![only("sites.product.viewed", "contact", vec![k("productId"), k("url"), k("viewId")])],
        ),
        t(
            "website.event",
            "sites",
            "An outside website tracks an event",
            vec![word("event"), word("url"), word("path"), word("host"), f("properties", "object", module_sight("sites")), fp("trackedEventId", "id"), fp("verified", "boolean")],
            vec![req("event", "text"), o("url", "text"), o("includeUnverified", "boolean")],
            vec![ev("sites.tracking.event")],
        ),
        t(
            "offer.granted",
            "memberships",
            "An Offer is granted",
            vec![fp("offerId", "id"), f("courseIds", "list", FactSight::Plain)],
            vec![o("offerId", "id"), o("courseId", "id")],
            vec![only(
                "memberships.entitlement.granted",
                "contact",
                vec![
                    k("offerId"),
                    k("entitlementId"),
                    k("source"),
                    m(vec![("courseIds", read(|data, _| match data.get("courseIds") {
                        Some(v @ Value::Array(_)) => v.clone(),
                        _ => json!([]),
                    }))]),
                ],
            )],
        ),
        t("course.completed", "memberships", "A course is completed", vec![fp("courseId", "id")], vec![req("courseId", "id")], vec![on("memberships.course.completed", "contact")]),
        t(
            "lesson.completed",
            "memberships",
            "A lesson is completed",
            vec![fp("courseId", "id"), fp("lessonId", "id")],
            vec![o("courseId", "id")],
            vec![only("memberships.lesson.completed", "contact", vec![k("courseId"), k("lessonId")])],
        ),
        t(
            "course.started",
            "memberships",
            "A Member starts a course",
            vec![fp("courseId", "id")],
            vec![o("courseId", "id")],
            vec![only("memberships.course.started", "contact", vec![k("courseId")])],
        ),
        t(
            "module.started",
            "memberships",
            "A Member starts a module of a course",
            vec![fp("courseId", "id"), fp("moduleId", "id")],
            vec![o("courseId", "id"), o("moduleId", "id")],
            vec![only("memberships.module.started", "contact", vec![k("courseId"), k("moduleId")])],
        ),
        t(
            "lesson.started",
            "memberships",
            "A Member starts a lesson",
            vec![fp("courseId", "id"), fp("moduleId", "id"), fp("lessonId", "id")],
            vec![o("courseId", "id"), o("lessonId", "id")],
            vec![only("memberships.lesson.started", "contact", vec![k("courseId"), k("moduleId"), k("lessonId")])],
        ),
        t(
            "module.completed",
            "memberships",
            "A Member completes every lesson of a module of a course",
            vec![fp("courseId", "id"), fp("moduleId", "id")],
            vec![o("courseId", "id"), o("moduleId", "id")],
            vec![only("memberships.module.completed", "contact", vec![k("courseId"), k("moduleId")])],
        ),
        t(
            "offer.removed",
            "memberships",
            "An Offer's access is removed",
            vec![fp("offerId", "id"), word("reason")],
            vec![o("offerId", "id")],
            vec![only("memberships.entitlement.ended", "contact", vec![k("offerId"), k("entitlementId"), k("reason")])],
        ),
        t("member.added", "memberships", "A Contact becomes a Member", vec![], vec![], vec![only("memberships.member.invited", "contact", vec![])]),
        t(
            "channel.access-granted",
            "memberships",
            "A Contact is given access to a private channel",
            vec![fp("channelId", "id"), fp("groupId", "id")],
            vec![o("groupId", "id"), o("channelId", "id")],
            vec![only("memberships.channel.access-granted", "contact", vec![k("channelId"), group_id()])],
        ),
        t(
            "channel.access-revoked",
            "memberships",
            "A Contact's access to a private channel is removed",
            vec![fp("channelId", "id"), fp("groupId", "id")],
            vec![o("groupId", "id"), o("channelId", "id")],
            vec![only("memberships.channel.access-revoked", "contact", vec![k("channelId"), group_id()])],
        ),
        t("group.joined", "memberships", "A community group is joined", vec![fp("groupId", "id")], vec![req("groupId", "id")], vec![on("memberships.group.joined", "contact")]),
        t(
            "group.join-declined",
            "memberships",
            "A Member's request to join a community group is declined",
            vec![fp("groupId", "id")],
            vec![o("groupId", "id")],
            vec![only("memberships.join-request.declined", "contact", vec![group_id()])],
        ),
        t(
            "group.post-created",
            "memberships",
            "A Member posts in a community group",
            vec![fp("groupId", "id"), fp("channelId", "id"), fp("postId", "id")],
            vec![o("groupId", "id")],
            vec![plus("memberships.post.created", "contact", vec![m(vec![("groupId", key("communityId"))])])],
        ),
        t(
            "group.comment-created",
            "memberships",
            "A Member comments in a group",
            vec![fp("groupId", "id"), fp("postId", "id"), fp("commentId", "id")],
            vec![o("groupId", "id")],
            vec![ev("memberships.comment.created")],
        ),
        t(
            "group.join-requested",
            "memberships",
            "A Member asks to join a community group",
            vec![fp("groupId", "id")],
            vec![o("groupId", "id")],
            vec![only("memberships.join-request.made", "contact", vec![group_id()])],
        ),
        t(
            "member.removed",
            "memberships",
            "A Member is removed, or deletes their own portal account",
            vec![word("how")],
            vec![],
            vec![
                only("memberships.member.removed", "contact", vec![m(vec![("how", is(json!("removed")))])]),
                only("memberships.member.deleted-self", "contact", vec![m(vec![("how", is(json!("deleted-self")))])]),
            ],
        ),
        t(
            "leaderboard.level",
            "memberships",
            "A Member reaches a level",
            vec![fp("groupId", "id"), fp("level", "number")],
            vec![req("groupId", "id"), req("level", "integer")],
            vec![ev("memberships.level.reached")],
        ),
        t(
            "certificate.issued",
            "memberships",
            "A certificate is issued",
            vec![fp("certificateId", "id"), fp("templateId", "id")],
            vec![o("templateId", "id")],
            vec![only("memberships.certificate.issued", "contact", vec![k("certificateId"), k("templateId")])],
        ),
        t(
            "badge.awarded",
            "memberships",
            "A badge is awarded",
            vec![fp("badgeId", "id"), fp("awardId", "id"), word("source")],
            vec![o("badgeId", "id")],
            vec![only("memberships.badge.awarded", "contact", vec![k("badgeId"), k("awardId"), k("source")])],
        ),
        t(
            "portal.signed-in",
            "memberships",
            "A Member signs in",
            vec![word("method")],
            vec![],
            vec![only("memberships.signed-in", "contact", vec![m(vec![("method", key("with"))])])],
        ),
        t(
            "portal.file-uploaded",
            "memberships",
            "A Member uploads a file in the Client Portal",
            vec![fp("fileId", "id"), f("name", "text", module_sight("memberships"))],
            vec![],
            vec![on("memberships.portal.file-uploaded", "contact")],
        ),
        t(
            "affiliate.sale",
            "affiliates",
            "An affiliate makes a sale (the workflow runs for the affiliate)",
            vec![fp("affiliateId", "id"), fp("customerContactId", "id"), fp("amount", "money"), fp("commission", "money"), fp("programId", "id")],
            vec![o("programId", "id")],
            vec![ev("affiliates.commission.saved")],
        ),
        t(
            "affiliate.created",
            "affiliates",
            "A Contact becomes an affiliate for the first time (the workflow runs for the affiliate)",
            vec![fp("affiliateId", "id"), fp("programId", "id")],
            vec![],
            vec![ev("affiliates.affiliate.enrolled")],
        ),
        t(
            "affiliate.enrolled",
            "affiliates",
            "An affiliate is added to an affiliate campaign (the workflow runs for the affiliate)",
            vec![fp("affiliateId", "id"), fp("programId", "id")],
            vec![o("programId", "id")],
            vec![ev("affiliates.affiliate.enrolled")],
        ),
        t(
            "affiliate.referral",
            "affiliates",
            "An affiliate refers a Contact",
            vec![fp("affiliateId", "id"), fp("affiliateContactId", "id"), fp("programId", "id")],
            vec![o("programId", "id")],
            vec![only("affiliates.referral.recorded", "contact", vec![k("referralId"), k("affiliateId"), k("programId"), k("affiliateContactId")])],
        ),
        t(
            "record.linked",
            "records",
            "A Contact, Company, Opportunity or custom object is linked to another",
            cat(vec![actor(), vec![fp("fromId", "id"), fp("toId", "id"), fp("labelId", "id")]]),
            vec![req("fromKind", "record-kind"), req("toKind", "record-kind"), req("labelId", "id"), req("enrol", "side")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "record.unlinked",
            "records",
            "A Contact, Company, Opportunity or custom object is unlinked from another",
            cat(vec![actor(), vec![fp("fromId", "id"), fp("toId", "id"), fp("labelId", "id")]]),
            vec![req("fromKind", "record-kind"), req("toKind", "record-kind"), o("labelId", "id"), req("enrol", "side")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "social-post.failed",
            "marketing",
            "A social post fails",
            vec![fp("postId", "id"), word("reason"), fp("channelAccountId", "id")],
            vec![o("channelAccountId", "id")],
            vec![plus("marketing.social-post.failed", "none", vec![m(vec![("channelAccountId", key("accountId"))])])],
        ),
        t(
            "social-post.approved",
            "marketing",
            "A social post is approved",
            vec![fp("postId", "id")],
            vec![],
            vec![plus(CAMPAIGN_APPROVED, "none", vec![m(vec![("postId", key("campaignId")), ("decision", is(json!("approved")))])])],
        ),
        t(
            "social-post.drafted",
            "marketing",
            "A social post is drafted",
            vec![fp("postId", "id"), fp("templateId", "id")],
            vec![],
            vec![on("marketing.social-post.drafted", "none")],
        ),
        t(
            "social-post.published",
            "marketing",
            "A social post is published",
            vec![fp("postId", "id"), word("status")],
            vec![],
            vec![on("marketing.social-post.published", "none")],
        ),
        t(
            "review.received",
            "reputation",
            "A new review is received",
            vec![fp("reviewId", "id"), fp("rating", "number"), word("site"), fp("sourceId", "id")],
            vec![o("site", "text"), o("sourceId", "id")],
            vec![on("reputation.review.received", "contact-or-none")],
        ),
        t(
            "video-testimonial.received",
            "reputation",
            "A new video testimonial is received",
            vec![fp("testimonialId", "id")],
            vec![],
            vec![on("reputation.video-testimonial.received", "contact")],
        ),
        t(
            "lead-form.submitted",
            "marketing",
            "A lead form on an ad is submitted",
            vec![fp("formId", "id"), answers(), fp("adId", "id"), fp("channelAccountId", "id")],
            vec![req("channelAccountId", "id"), o("formId", "id")],
            vec![on("marketing.ad-lead.submitted", "contact")],
        ),
        t(
            "prospect.added-to-crm",
            "marketing",
            "A prospect becomes a Contact",
            vec![
                fp("prospectId", "id"),
                fp("made", "boolean"),
                fp("opportunityId", "id"),
                f("category", "text", module_sight("marketing")),
                f("city", "text", module_sight("marketing")),
                word("source"),
            ],
            vec![o("category", "text"), o("city", "text"), o("source", "prospect-source")],
            vec![only(
                "prospects.added-to-crm",
                "contact",
                vec![
                    k("prospectId"),
                    m(vec![("made", read(|data, _| Value::Bool(data.get("made") == Some(&Value::Bool(true)))))]),
                    k("opportunityId"),
                    k("category"),
                    k("city"),
                    k("source"),
                ],
            )],
        ),
        t(
            "social-comment.received",
            "conversations",
            "A comment is left on a post",
            vec![fp("commentId", "id"), f("body", "text", module_sight("conversations")), fp("postId", "id"), fp("channelAccountId", "id")],
            vec![req("channelAccountId", "id"), o("match", "match")],
            vec![plus("conversations.comment.received", "contact", vec![m(vec![("commentId", read(|data, _| data.get("messageId").cloned().unwrap_or(Value::Null)))])])],
        ),
        t(
            "slack.message",
            "integrations",
            "A message is posted in a Slack channel",
            vec![f("text", "text", FactSight::Plain), word("user"), word("channel")],
            vec![req("channel", "text")],
            vec![on("integrations.slack.message", "none")],
        ),
        t("shopify.order", "integrations", "A Shopify order is placed", vec![word("orderId"), fp("amount", "money")], vec![], vec![]),
        t(
            "phone-menu.option",
            "phone",
            "A caller picks an option of a phone menu",
            vec![fp("callId", "id"), word("option"), fp("channelAccountId", "id"), fp("ivrId", "id")],
            vec![req("channelAccountId", "id"), req("option", "text")],
            vec![on("calls.menu-option", "contact"), ev("calls.ended")],
        ),
        t(
            "phone-menu.reached",
            "phone",
            "A call reaches a phone menu",
            vec![fp("callId", "id"), fp("ivrId", "id"), fp("channelAccountId", "id")],
            vec![o("channelAccountId", "id"), o("ivrId", "id")],
            vec![
                when(only("phone.call.received", "contact", vec![m(vec![("callId", or_record("callId")), ("channelAccountId", key("numberId"))]), k("ivrId")]), |data| {
                    is_nonempty_string(data.get("ivrId")) && data.get("status").and_then(Value::as_str) != Some("rejected")
                }),
                ev("calls.ended"),
            ],
        ),
        t("app.event", "apps", "An App reports one of its trigger events", vec![fp("facts", "object")], vec![req("appId", "id"), req("key", "text")], vec![]),
    ]
});

pub static TRIGGER_BY_KIND: LazyLock<BTreeMap<&'static str, TriggerSpec>> = LazyLock::new(|| TRIGGER_CATALOGUE.iter().map(|spec| (spec.kind, spec.clone())).collect());

pub fn trigger_spec(kind: &str) -> Option<&'static TriggerSpec> {
    TRIGGER_BY_KIND.get(kind)
}

pub fn fact_path_of(kind: &str, field: &str) -> Option<String> {
    let path = field.strip_prefix("trigger.").unwrap_or(field);
    let head = path.split('.').next().unwrap_or("");
    let named = trigger_spec(kind).is_some_and(|spec| spec.facts.iter().any(|f| f.name == head));
    if field.starts_with("trigger.") || named { Some(path.to_owned()) } else { None }
}

#[derive(Clone, Copy)]
pub struct TriggerRef {
    pub option: &'static str,
    pub binding: &'static str,
    pub label: &'static str,
}

const fn r(option: &'static str, binding: &'static str, label: &'static str) -> TriggerRef {
    TriggerRef { option, binding, label }
}

pub fn trigger_refs(kind: &str) -> Vec<TriggerRef> {
    match kind {
        "appointment.booked" | "appointment.status-changed" | "appointment.cancelled" | "appointment.rescheduled" => vec![r("calendarId", "calendar", "Calendar")],
        "opportunity.stage-entered" | "opportunity.stale" => vec![r("pipelineId", "pipeline", "Pipeline"), r("stageId", "other", "Pipeline stage")],
        "opportunity.status-changed" => vec![r("pipelineId", "pipeline", "Pipeline")],
        "form.submitted" => vec![r("formId", "form", "Form")],
        "review.received" => vec![r("sourceId", "other", "Review site")],
        "survey.answered" => vec![r("surveyId", "form", "Survey")],
        "quiz.scored" => vec![r("quizId", "form", "Quiz")],
        "invoice.paid" | "invoice.changed" | "estimate.changed" | "order.placed" | "product-review.submitted" | "cart.added" | "product.viewed" => vec![r("productId", "other", "Product")],
        "email.clicked" => vec![r("templateId", "template", "Email template")],
        "message.received" => vec![r("channelAccountId", "channel-account", "Channel account")],
        "call.ended" => vec![r("channelAccountId", "channel-account", "Phone number"), r("agentId", "other", "AI agent")],
        "ai-agent.handed-off" | "ai-agent.followed-up" => vec![r("agentId", "other", "AI agent")],
        "phone-menu.option" => vec![r("channelAccountId", "channel-account", "Phone number")],
        "phone-menu.reached" => vec![r("channelAccountId", "channel-account", "Phone number"), r("ivrId", "other", "Phone menu")],
        "social-comment.received" | "social-post.failed" => vec![r("channelAccountId", "channel-account", "Social account")],
        "lead-form.submitted" => vec![r("channelAccountId", "other", "Ad account")],
        "schedule" => vec![r("smartListId", "other", "Smart list")],
        "trigger-link.clicked" => vec![r("linkId", "other", "Trigger link")],
        "offer.granted" => vec![r("offerId", "other", "Offer"), r("courseId", "other", "Course")],
        "course.completed" | "lesson.completed" | "course.started" => vec![r("courseId", "other", "Course")],
        "module.started" | "module.completed" => vec![r("courseId", "other", "Course"), r("moduleId", "other", "Course module")],
        "lesson.started" => vec![r("courseId", "other", "Course"), r("lessonId", "other", "Lesson")],
        "offer.removed" => vec![r("offerId", "other", "Offer")],
        "channel.access-granted" | "channel.access-revoked" => vec![r("groupId", "other", "Community group"), r("channelId", "other", "Private channel")],
        "group.joined" | "group.join-declined" | "group.post-created" | "group.comment-created" | "group.join-requested" | "leaderboard.level" => {
            vec![r("groupId", "other", "Community group")]
        }
        "certificate.issued" => vec![r("templateId", "other", "Certificate template")],
        "badge.awarded" => vec![r("badgeId", "other", "Badge")],
        "record.linked" | "record.unlinked" => vec![r("labelId", "other", "Link label")],
        "affiliate.sale" | "affiliate.referral" | "affiliate.enrolled" => vec![r("programId", "other", "Affiliate campaign")],
        _ => vec![],
    }
}

#[derive(Clone, Copy)]
pub struct StepRight {
    pub module: &'static str,
    pub action: &'static str,
}

const fn sr(module: &'static str, action: &'static str) -> StepRight {
    StepRight { module, action }
}

pub fn step_rights(kind: &str) -> Option<Vec<StepRight>> {
    Some(match kind {
        "send" => vec![sr("conversations", "send")],
        "channel-window" => vec![sr("conversations", "view")],
        "interactive" => vec![sr("conversations", "send")],
        "comment-reply" => vec![sr("conversations", "send")],
        "call" => vec![sr("phone", "send")],
        "ai-call" => vec![sr("conversations", "send"), sr("ai", "view")],
        "voicemail-drop" => vec![sr("phone", "send")],
        "phone-menu" => vec![sr("phone", "edit")],
        "task" => vec![sr("tasks", "create")],
        "manual-action" => vec![sr("conversations", "edit")],
        "tags" => vec![sr("contacts", "edit")],
        "copy-contact" => vec![sr("contacts", "view"), sr("contacts", "create")],
        "update" => vec![sr("contacts", "edit")],
        "find-create" => vec![sr("contacts", "create")],
        "assign" => vec![sr("contacts", "edit")],
        "note" => vec![sr("notes", "create")],
        "delete" => vec![sr("contacts", "delete")],
        "opportunity" => vec![sr("opportunities", "edit")],
        "find-opportunity" => vec![sr("opportunities", "view")],
        "conversation" => vec![sr("conversations", "edit")],
        "log-call" => vec![sr("conversations", "edit")],
        "book-appointment" => vec![sr("calendars", "create")],
        "appointment-status" => vec![sr("calendars", "edit")],
        "review-request" => vec![sr("reputation", "send")],
        "invoice" => vec![sr("payments", "create"), sr("payments", "send")],
        "charge" => vec![sr("payments", "create")],
        "offer-access" => vec![sr("memberships", "edit")],
        "badge" => vec![sr("memberships", "edit")],
        "channel-access" => vec![sr("memberships", "edit")],
        "affiliate" => vec![sr("marketing", "edit")],
        "workflow" => vec![sr("workflows", "edit")],
        _ => return None,
    })
}

pub fn step_branch_ids(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "call" => &["answered", "voicemail", "busy", "user-no-answer", "no-answer"],
        "ai-call" => &["answered", "voicemail", "no-answer", "busy", "failed", "outside-hours"],
        "find-create" => &["found", "created", "several"],
        "find-opportunity" => &["found", "none"],
        _ => return None,
    })
}

pub fn step_summary(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "send" => "Sends the enrolled Contact a message on a Channel: a body (with a subject for email), an email template, or an approved WhatsApp template with its variables.",
        "channel-window" => "Checks whether the network's reply window on a Channel (WhatsApp's 24 hours) is still open for the Contact; branches in order: open, closed.",
        "interactive" => "Sends a message with choices and waits some minutes for the answer; one branch per choice, in order, then one for no answer.",
        "comment-reply" => "Replies to the social comment that started the Enrollment: in public under it, in private to whoever wrote it, or both.",
        "call" => "Rings a User first (the Record's owner, or one named), then calls the Contact from a number; branches by id: answered, voicemail, busy, user-no-answer, no-answer.",
        "voicemail-drop" => "Leaves a recording in the Contact's voicemail, from a number.",
        "ai-call" => "An AI agent calls the Contact from a number and talks with them (it may update their details and book a meeting); the step waits for the call to end and keeps its outcome, seconds, the booking made (bookingId), the fields updated and the summary for later steps; branches by id: answered, voicemail, no-answer, busy, failed, outside-hours.",
        "phone-menu" => "Sends the call that started the Enrollment on to another option of its phone menu.",
        "notify" => "Tells Users (the owner, the followers, or Users named) with a Notification, and with a text to their own phone when asked.",
        "task" => "Adds a Task about the Record for its owner (with \"otherwise\" naming the User who gets it when the Record has no owner), a User named, or Users taking turns, due some time from now.",
        "manual-action" => "Queues a call to place or a text to send by hand to the Contact, in Conversations' Manual Actions, for their owner, a User named, or Users taking turns; a text's words fill as it is queued.",
        "tags" => "Adds tags to the Record, or removes them.",
        "copy-contact" => "Copies the enrolled Contact into the named destination business using its duplicate and required-field rules. The source keeps its activity and consent history. Do Not Disturb carries over.",
        "update" => "Changes the Record's fields: each change sets a field, clears it, or copies another field into it.",
        "find-create" => "Finds a Record of a kind by one field, creates it when none matches, and links it to the enrolled Record; branches by id: found, created, several.",
        "assign" => "Sets or clears the Record's owner, or adds or removes followers; the Users named may take turns.",
        "note" => "Adds a note to the Record.",
        "delete" => "Moves the Record to the trash.",
        "opportunity" => "Adds an Opportunity for the Contact to a pipeline, or changes the one they have there: its name (\"opportunityName\"; none names a new one after the Contact and keeps the name of one found), stage, status, value, owner and source; with \"action\": \"remove\", moves the Contact's Opportunities in the pipeline to the trash.",
        "book-appointment" => "Books the Contact on a Calendar at its next open time (\"when\": \"next-open\", within 62 days) or at the time given (\"when\": \"given\", \"start\" an instant or a merge field holding one), then sets the appointment's status when \"status\" names one; the appointment is the step's output.",
        "appointment-status" => "Sets an appointment's status (booked, confirmed, showed, no-show, cancelled or one of the Sub-account's own): the appointment that started the Enrollment (\"appointment\": \"trigger\", an appointment trigger's bookingId), or the Contact's next upcoming one (\"next\", on \"calendarId\" when given); cancelled cancels it.",
        "review-request" => "Asks the Contact for a review by SMS, email or WhatsApp, with the review link, a chosen review site or a video collector.",
        "invoice" => "Makes an invoice, an estimate or a recurring invoice of the items given, and sends it to the Contact by email or text.",
        "charge" => "Charges the Contact's saved card an amount, or the amount a field holds; branches by id, else in order: paid, failed, unknown.",
        "offer-access" => "Grants the Contact an Offer, or revokes it.",
        "badge" => "Awards the Contact a Client Portal badge, or takes it back.",
        "channel-access" => "Gives the Contact a community group's private channel, or takes them out of it; the Contact must be a Member of the channel's group to be given it.",
        "affiliate" => "Adds the Contact to an affiliate campaign, updates or removes them, refers them to the affiliate named, or records a sale for the affiliate who referred them.",
        "webhook" => "Sends one HTTPS request to an outside address, with a credential when one is named, and keeps the answer (status, body) for later steps; branches in order: success, failure.",
        "workflow" => "Adds the Record to other workflows, removes it from the ones named, or removes it from every other workflow.",
        "approval" => "Asks the Users named to approve, and waits for an answer or for its hours to pass; branches in order: approved, rejected, no-answer.",
        "tool" => "Calls any tool a workflow may call (workflows.tools.list names them and gives their inputs), its input filled from merge fields, and keeps the output for later steps.",
        "app-action" => "Sends the fields chosen to an action an installed App registered, and keeps its answer for later steps.",
        "wait" => "Holds the Enrollment for a time (\"for\"); until a date, a weekday, a time of day or the next opening of a recurring window (\"until\"); until an event comes within a time (\"event\": the reply of the Contact or of a User, an opened email, a clicked trigger link, a completed Task or an appointment; the first branch when it comes, the second when it does not); or until the Record meets a filter (\"conditions\": the first branch once it does, the second when its time runs out first).",
        "if-else" => "Takes the first branch whose condition (a filter on the Record, the trigger or earlier steps) holds, and the last branch when none does.",
        "goto" => "Goes to the step named in \"target\".",
        "split" => "Takes one branch at random, each as likely as its percentage; the percentages add up to 100.",
        "ab-test" => "A split that also counts a goal per branch (a reply, a click or an appointment within some days), to name the winner.",
        "router" => "Takes the branch that lists the value (merge fields filled in), else the branch that lists none.",
        "loop" => "Runs the steps from \"body\" once for each item of the list \"over\" names, or \"times\" times, the item kept as {{steps.<its id>.item}}; a step of the body with no next goes back to the loop, which goes on to its own next after the last round.",
        "goal" => "A goal: an Enrollment that meets it (a tag on the Record, or an event) jumps here, skipping the steps before it; one that reaches it unmet waits, goes on or ends, as \"whenUnmet\" says.",
        "drip" => "Lets Enrollments on in batches: at most \"batchSize\" at a time, a new batch every \"every\" (minutes, hours or days); the first batch goes at once, and an Enrollment that arrives when the running batch is full waits for the next.",
        "formatter" => "Works a value out of its inputs with one operation (such as text.upper, number.add, number.subtract, number.multiply, number.divide, number.round, date.format or list.join), keeps it for later steps under the name in \"output\", and writes it to a field when \"writeTo\" names one.",
        "code" => "Runs JavaScript with its inputs filled from merge fields; the code reaches only the hosts it lists and reads only the credentials it names; branches by id, else in order: success, failure.",
        "find-opportunity" => "Finds the Contact's Opportunity of the status named (\"any\" for every status), in the pipeline and stage when they are named, and keeps its id, name, pipelineId, stageId and status for later steps ({{steps.<its id>.id}}); branches by id: found, none.",
        "conversation" => "Changes the Contact's conversations: marks them read or unread, closes or reopens them, or stars them or takes the star off.",
        "log-call" => "Logs a call made outside the phone system on the Contact: its direction, the number, when (when the step runs unless \"at\" says: an instant with its zone, or a date and time in the workflow's zone), how long, its outcome and a note.",
        "ai" => "Asks an AI model to summarise, translate, classify, extract, decide, write, do an agent task or make media, and writes the answer to a note or a field; branches by id: success, failure, and for a decision the branch the model chose or unsure.",
        _ => return None,
    })
}

pub const STEP_SHARED: &str = "Every step has these fields besides its kind's own: \"id\" (its own among the definition's steps and triggers), \"name\" (optional, a label), \"disabled\" (optional: true switches the step off, and the Enrollment goes on past it) and \"next\" (the id of the step after it, or null at the end). A step that has \"branches\" goes on by one of them: each branch is { \"id\", \"name\" (optional), \"next\" }, chosen as its kind says.";

pub fn step_tools(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "send" | "interactive" | "comment-reply" => &["conversations.send"],
        "call" => &["calls.start"],
        "ai-call" => &["live-ai-agents.outbound.start", "live-ai-agents.calls.outcome"],
        "voicemail-drop" => &["voicemail-drops.send"],
        "phone-menu" => &["calls.fallback"],
        "notify" => &["notifications.send"],
        "task" => &["tasks.create"],
        "manual-action" => &["conversations.manual-actions.create"],
        "tags" => &["records.tags.add", "records.tags.remove"],
        "copy-contact" => &["contacts.copy"],
        "update" => &["contacts.update", "records.update"],
        "find-create" => &["records.search", "records.create", "records.links.add"],
        "assign" => &["records.owner.set", "records.followers.add", "records.followers.remove"],
        "note" => &["records.notes.create"],
        "delete" => &["contacts.delete", "records.delete"],
        "opportunity" => &["opportunities.create", "opportunities.update", "pipelines.get"],
        "find-opportunity" => &["opportunities.list"],
        "conversation" => &["conversations.list", "conversations.mark-read", "conversations.mark-unread", "conversations.update"],
        "log-call" => &["calls.log"],
        "book-appointment" => &["calendars.bookings.create", "calendars.slots.list", "calendars.statuses.list", "calendars.bookings.update"],
        "appointment-status" => &["calendars.bookings.update", "calendars.bookings.cancel", "calendars.bookings.list", "calendars.bookings.get"],
        "review-request" => &["review-requests.send"],
        "invoice" => &["payments.invoices.create", "payments.invoices.send"],
        "charge" => &["payments.cards.charge"],
        "offer-access" => &["memberships.entitlements.grant", "memberships.entitlements.revoke"],
        "badge" => &["memberships.badges.award", "memberships.badges.revoke"],
        "channel-access" => &["memberships.channels.access.grant", "memberships.channels.access.revoke"],
        "affiliate" => &["affiliates.create", "affiliates.list", "affiliates.remove", "affiliates.sales.add", "affiliates.referrals.record", "affiliates.update"],
        "workflow" => &["workflows.enrol", "workflows.enrollments.remove"],
        "approval" => &["workflows.approvals.request"],
        "code" => &["workflows.code.run"],
        "ai" => &["ai.generate", "live-ai-agents.run"],
        _ => return None,
    })
}

pub const STEP_TOOLS_KINDS: [&str; 32] = [
    "send", "interactive", "comment-reply", "call", "ai-call", "voicemail-drop", "phone-menu", "notify", "task", "manual-action", "tags", "copy-contact", "update", "find-create", "assign", "note",
    "delete", "opportunity", "find-opportunity", "conversation", "log-call", "book-appointment", "appointment-status", "review-request", "invoice", "charge", "offer-access", "badge", "channel-access",
    "affiliate", "workflow", "approval",
];

pub const POST_APPROVAL_TOOL: &str = "campaigns.approval.request";

pub fn conversation_tool(action: &str) -> Option<&'static str> {
    Some(match action {
        "mark-read" => "conversations.mark-read",
        "mark-unread" => "conversations.mark-unread",
        "close" | "reopen" | "star" | "unstar" => "conversations.update",
        _ => return None,
    })
}

pub fn tools_of_step(step: &Value) -> Vec<&'static str> {
    let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "approval" && step.get("about").and_then(Value::as_str) == Some("post") {
        return vec![POST_APPROVAL_TOOL];
    }
    if kind == "opportunity" && step.get("action").and_then(Value::as_str) == Some("remove") {
        return vec!["opportunities.list", "opportunities.delete"];
    }
    if kind == "conversation" {
        return match step.get("action").and_then(Value::as_str).and_then(conversation_tool) {
            None => vec!["conversations.list"],
            Some(tool) => vec!["conversations.list", tool],
        };
    }
    step_tools(kind).map(<[&str]>::to_vec).unwrap_or_default()
}

pub const CONTACT_FIELDS: [&str; 11] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "dateOfBirth", "address", "timeZone", "source"];

pub const SENDING_KINDS: [&str; 7] = ["send", "interactive", "call", "ai-call", "voicemail-drop", "review-request", "invoice"];

pub fn choice_limit(channel: &str) -> Option<usize> {
    Some(match channel {
        "whatsapp" => 3,
        "live-chat" => 10,
        "facebook" | "instagram" => 13,
        "telegram" | "sms" | "mms" | "email" => 10,
        _ => return None,
    })
}
