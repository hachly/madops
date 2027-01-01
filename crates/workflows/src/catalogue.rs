// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::seams::engine::{HOOK_EVENT, RECORDS_CHANGED};
use madops_base::tenant::is_the_team;
use serde_json::{Value, json};

use crate::js::Obj;

pub const CATALOGUE_VERSION: &str = "2026-12-24.1";

#[derive(Clone, Debug)]
pub enum FactSight {
    Plain,
    FieldKeyed,
    Fields(Vec<&'static str>),
    FieldOf(&'static str),
    Record { record: &'static str, id_fact: &'static str, fields: Vec<&'static str> },
    Module(&'static str),
    RecordName { kind_fact: &'static str, kind: &'static str, id_fact: &'static str },
}

#[derive(Clone, Debug)]
pub struct FactSpec {
    pub name: &'static str,
    pub type_: &'static str,
    pub sight: FactSight,
    pub of: Option<&'static str>,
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
    FactSpec { name, type_, sight, of: None }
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

fn only_of(kind: &'static str, facts: Vec<FactSpec>) -> Vec<FactSpec> {
    facts.into_iter().map(|fact| FactSpec { of: Some(kind), ..fact }).collect()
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
        ("booking-by", vec!["contact", "business"]),
        ("call-type", vec!["human", "ai"]),
        ("handoff-outcome", vec!["person", "waiting", "agent", "ticket"]),
        ("subscription-change", vec!["created", "ended", "unpaid", "recovered", "moved"]),
        ("email-event", vec!["delivered", "bounced", "complained"]),
        ("invoice-change", vec!["sent", "partly-paid", "overdue", "voided", "closed", "viewed"]),
        ("estimate-change", vec!["sent", "viewed", "accepted", "declined"]),
        ("score-crossing", vec!["above", "below"]),
        ("prospect-source", vec!["manual", "provider"]),
        ("issue-change", vec!["new", "returned", "resolved"]),
        ("issue-level", vec!["fatal", "error", "warning", "info", "debug"]),
        ("linear-status", vec!["triage", "backlog", "unstarted", "started", "completed", "canceled", "duplicate"]),
    ])
});

pub static PUBLISHED_OPTION_VALUES: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    BTreeMap::from([
        ("opportunity-status", vec!["open", "won", "lost", "abandoned"]),
        ("call-outcome", vec!["answered", "missed", "voicemail", "busy", "failed", "blocked"]),
        ("direction", vec!["inbound", "outbound"]),
        ("side", vec!["from", "to"]),
        ("channel", crate::schemas::CHANNEL_KINDS.to_vec()),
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

pub struct NamedThing {
    pub fact: &'static str,
    pub read: &'static str,
    module: &'static str,
}

pub const NAME_READS: [&str; 24] = [
    "ad-accounts.list",
    "affiliate-programs.get",
    "calendars.bookings.said",
    "calendars.get",
    "campaigns.get",
    "channel-accounts.get",
    "email-templates.get",
    "ivr.list",
    "links.get",
    "live-ai-agents.get",
    "memberships.badges.list",
    "memberships.certificates.templates.list",
    "memberships.communities.get",
    "memberships.communities.list",
    "memberships.courses.get",
    "memberships.courses.list",
    "memberships.offers.get",
    "payments.invoices.said",
    "payments.products.get",
    "pipelines.list",
    "records.link-labels.get",
    "sites.forms.get",
    "social-accounts.get",
    "users.get",
];

pub fn named_thing(kind: &str, id_fact: &str) -> Option<NamedThing> {
    let (fact, read, module) = match (kind, id_fact) {
        ("lead-form.submitted", "formId") => return None,
        ("lead-form.submitted", "channelAccountId") => ("adAccountName", "ad-accounts.list", "marketing"),
        ("social-post.failed", "channelAccountId") => ("socialAccountName", "social-accounts.get", "marketing"),
        ("social-post.failed" | "social-post.approved" | "social-post.drafted" | "social-post.published", "postId") => ("postName", "campaigns.get", "marketing"),
        ("email.clicked", "templateId") => ("templateName", "email-templates.get", "email"),
        ("certificate.issued", "templateId") => ("certificateName", "memberships.certificates.templates.list", "memberships"),
        (_, "agentId") => ("agentName", "live-ai-agents.get", "ai"),
        (_, "toAgentId") => ("toAgentName", "live-ai-agents.get", "ai"),
        (_, "assigneeId") => ("assigneeName", "users.get", "contacts"),
        (_, "badgeId") => ("badgeName", "memberships.badges.list", "memberships"),
        (_, "calendarId") => ("calendarName", "calendars.get", "calendars"),
        (_, "channelAccountId") => ("channelAccountName", "channel-accounts.get", "conversations"),
        (_, "channelId") => ("channelName", "memberships.communities.list", "memberships"),
        (_, "courseId") => ("courseName", "memberships.courses.get", "memberships"),
        (_, "courseIds") => ("courseNames", "memberships.courses.get", "memberships"),
        (_, "formId") => ("formName", "sites.forms.get", "sites"),
        (_, "groupId") => ("groupName", "memberships.communities.get", "memberships"),
        (_, "ivrId") => ("ivrName", "ivr.list", "phone"),
        (_, "labelId") => ("labelName", "records.link-labels.get", "contacts"),
        (_, "lessonId") => ("lessonName", "memberships.courses.list", "memberships"),
        (_, "linkId") => ("linkName", "links.get", "sites"),
        (_, "moduleId") => ("moduleName", "memberships.courses.list", "memberships"),
        (_, "offerId") => ("offerName", "memberships.offers.get", "memberships"),
        (_, "pipelineId") => ("pipelineName", "pipelines.list", "opportunities"),
        (_, "productId") => ("productName", "payments.products.get", "payments"),
        (_, "productIds") => ("productNames", "payments.products.get", "payments"),
        (_, "programId") => ("programName", "affiliate-programs.get", "marketing"),
        (_, "quizId") => ("quizName", "sites.forms.get", "sites"),
        (_, "stageId") => ("stageName", "pipelines.list", "opportunities"),
        (_, "surveyId") => ("surveyName", "sites.forms.get", "sites"),
        _ => return None,
    };
    Some(NamedThing { fact, read, module })
}

pub fn named_record(id_fact: &str) -> Option<(&'static str, FactSight)> {
    let (fact, kind_fact, kind, id_fact) = match id_fact {
        "fromId" => ("fromName", "fromKind", "contact", "fromId"),
        "toId" => ("toName", "toKind", "contact", "toId"),
        "affiliateContactId" => ("affiliateName", "", "contact", "affiliateContactId"),
        "customerContactId" => ("customerName", "", "contact", "customerContactId"),
        "signerIds" => ("signerNames", "", "contact", "signerIds"),
        "taskId" => ("title", "", "task", "taskId"),
        _ => return None,
    };
    Some((fact, FactSight::RecordName { kind_fact, kind, id_fact }))
}

pub const SAID: [(&str, &str, &[(&str, &str)]); 2] = [
    ("bookingId", "calendars.bookings.said", &[("with", "text"), ("location", "text"), ("manageLink", "text"), ("opportunityId", "id")]),
    ("invoiceId", "payments.invoices.said", &[("payLink", "text")]),
];

pub fn fact_note(name: &str) -> Option<&'static str> {
    Some(match name {
        "with" => "Who the appointment is with: the person's name, not the business",
        "location" => "Where the appointment is: its address, or its video call",
        "by" => "Who did it: \"contact\" when the Contact did, themselves or through the AI agent they were talking to; \"business\" when a User, the Assistant, a Workflow or a connected calendar did",
        "manageLink" => "The customer's own link to change or cancel this appointment; a booking page's link would book another one",
        "payLink" => "The customer's own link to pay this invoice. Reminders with it go by themselves on the days in payments.settings.update (reminderDays): offer those before a workflow that chases payment",
        _ => return None,
    })
}

fn t(kind: &'static str, module: &'static str, description: &'static str, mut facts: Vec<FactSpec>, options: Vec<OptionSpec>, from: Vec<Source>) -> TriggerSpec {
    for (id_fact, read, said) in SAID {
        if kind != "invoice.paid" && read.starts_with(module) && facts.iter().any(|fact| fact.name == id_fact) {
            facts.extend(said.iter().map(|(name, type_)| f(name, type_, module_sight(module))));
        }
    }
    facts.extend(facts.iter().filter_map(|fact| named_thing(kind, fact.name)).map(|named| f(named.fact, "text", module_sight(named.module))).collect::<Vec<_>>());
    facts.extend(facts.iter().filter_map(|fact| named_record(fact.name)).filter(|(name, _)| !facts.iter().any(|fact| fact.name == *name)).map(|(name, sight)| f(name, "text", sight)).collect::<Vec<_>>());
    let no_record = from.iter().any(|s| matches!(s, Source::Fires(f) if f.on == "none"));
    TriggerSpec { kind, module, description, facts, options, no_record, seen_in: seen_in(module), from }
}

fn visits(kind: &'static str, event: &'static str, description: &'static str) -> TriggerSpec {
    let facts = ["offerId", "subscriptionId", "orderId", "bookingId"].map(|name| fp(name, "id")).into_iter().chain([fp("left", "number"), fp("start", "date")]).collect();
    t(kind, "memberships", description, facts, vec![o("offerId", "id")], vec![only(event, "contact", ["left", "offerId", "subscriptionId", "orderId", "bookingId", "start"].map(k).to_vec())])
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

pub static UNTRUSTED_FACTS: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| BTreeMap::from([("website.event", vec!["event", "url", "path", "host", "properties"]), (crate::agent_tool::TRIGGER, vec!["inputs"])]));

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
            cat(vec![
                actor(),
                vec![word("kind"), f("name", "text", fields(&["firstName", "lastName"]))],
                only_of("contact", contact_facts().into_iter().filter(|fact| fact.name != "name").collect()),
                only_of("company", vec![f("domain", "text", fields(&["domain"]))]),
            ]),
            vec![req("kind", "record-kind")],
            vec![
                ev("contacts.created"),
                created("companies.created"),
                created("opportunities.created"),
                created("custom-objects.records.created"),
                created("tickets.opened"),
                ev("tasks.created"),
                created("projects.created"),
            ],
        ),
        t(
            "record.field-changed",
            "records",
            "A field of a Contact, Company, Opportunity or custom object changes: name which in kind, or any of them starts it",
            cat(vec![actor(), vec![word("field"), f("from", "text", FactSight::FieldOf("field")), f("to", "text", FactSight::FieldOf("field"))]]),
            vec![o("kind", "record-kind"), req("field", "field"), o("to", "text")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t("tag.added", "records", "A tag is added to a Contact, Company, Opportunity or custom object: name which in kind, or any of them starts it", cat(vec![actor(), vec![word("tag")]]), vec![o("kind", "record-kind"), req("tag", "tag")], vec![ev(RECORDS_CHANGED)]),
        t("tag.removed", "records", "A tag is taken off a Contact, Company, Opportunity or custom object: name which in kind, or any of them starts it", cat(vec![actor(), vec![word("tag")]]), vec![o("kind", "record-kind"), req("tag", "tag")], vec![ev(RECORDS_CHANGED)]),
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
            "A note is added to a Contact, Company, Opportunity or custom object: name which in kind, or any of them starts it",
            cat(vec![actor(), vec![f("body", "text", module_sight("notes")), fp("noteId", "id")]]),
            vec![o("kind", "record-kind")],
            vec![ev(RECORDS_CHANGED)],
        ),
        t(
            "note.changed",
            "records",
            "A note's text on a Contact, Company, Opportunity or custom object is changed: name which in kind, or any of them starts it",
            cat(vec![actor(), vec![f("body", "text", module_sight("notes")), fp("noteId", "id")]]),
            vec![o("kind", "record-kind")],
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
            "A date in a field of a Contact, or of a Record of the kind given (Company, Opportunity or custom object), comes round, such as a birthday, a wedding or the end of a lease",
            vec![word("field"), f("date", "date", FactSight::FieldOf("field"))],
            vec![o("kind", "record-kind"), req("field", "date-field"), req("offsetDays", "integer"), req("at", "time"), req("yearly", "boolean")],
            vec![ev(RECORDS_CHANGED), ev("contacts.created"), ev("companies.created"), ev("opportunities.created"), ev("custom-objects.records.created")],
        ),
        t(
            "message.received",
            "conversations",
            "A message comes in",
            vec![word("channel"), fp("channelAccountId", "id"), f("body", "text", module_sight("conversations")), fp("messageId", "id")],
            vec![o("channel", "channel"), o("channelAccountId", "id"), o("match", "match"), o("firstOnly", "boolean")],
            vec![on("conversations.message.received", "contact")],
        ),
        t(
            "message.user-replied",
            "conversations",
            "A User replies in a conversation",
            cat(vec![actor(), vec![word("channel"), f("body", "text", module_sight("conversations"))]]),
            vec![],
            vec![
                ev("conversations.message.sent"), ev("conversations.call.replied"),
                when(plus("conversations.message.status", "contact", vec![m(vec![("actor", Read::Keys(vec!["by"]))])]), |data| {
                    data.contains_key("body") && data.get("by").and_then(|by| by.get("kind")).and_then(Value::as_str).is_some_and(is_the_team)
                }),
            ],
        ),
        t(
            "message.failed",
            "conversations",
            "A message could not be delivered",
            vec![word("channel"), word("reason"), fp("messageId", "id")],
            vec![o("channel", "channel")],
            vec![when(plus("conversations.message.status", "contact", vec![m(vec![("reason", Read::Keys(vec!["errorCode", "reason"]))])]), |data| {
                matches!(data.get("status").and_then(Value::as_str), Some("failed" | "undelivered"))
            })],
        ),
        t("ticket.opened", "conversations", "A Ticket opens", cat(vec![actor(), ticket_facts()]), vec![o("priority", "ticket-priority")], vec![on("tickets.opened", "record")]),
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
            vec![on("tickets.assigned", "record"), when(on("tickets.opened", "record"), |data| is_nonempty_string(data.get("assigneeId")))],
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
            vec![fp("calendarId", "id"), fp("bookingId", "id"), fp("start", "date"), fp("end", "date"), word("itemKind"), word("by")],
            vec![o("calendarId", "id"), o("itemKind", "booking-item"), o("by", "booking-by")],
            vec![on("calendars.booking.created", "contact")],
        ),
        t(
            "appointment.status-changed",
            "calendars",
            "An appointment's status changes",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), word("status"), word("by")],
            vec![o("calendarId", "id"), req("status", "appointment-status"), o("by", "booking-by")],
            vec![on("calendars.booking.status-changed", "contact")],
        ),
        t(
            "appointment.cancelled",
            "calendars",
            "An appointment is cancelled",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), f("reason", "text", module_sight("calendars")), word("by")],
            vec![o("calendarId", "id"), o("by", "booking-by")],
            vec![on("calendars.booking.cancelled", "contact")],
        ),
        t(
            "appointment.rescheduled",
            "calendars",
            "An appointment is rescheduled",
            vec![fp("calendarId", "id"), fp("bookingId", "id"), fp("start", "date"), fp("end", "date"), fp("previousStart", "date"), word("by")],
            vec![o("calendarId", "id"), o("by", "booking-by")],
            vec![on("calendars.booking.rescheduled", "contact")],
        ),
        t(
            "class.place-opened",
            "calendars",
            "A place opens in a class someone waits for",
            vec![fp("calendarId", "id"), fp("start", "date"), fp("end", "date")],
            vec![o("calendarId", "id")],
            vec![on("calendars.waitlist.place-opened", "contact")],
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
        t("webinar.attended", "sites", "Someone attends a webinar", vec![fp("webinarId", "id"), fp("startsAt", "date")], vec![o("webinarId", "id")], vec![on("sites.webinar.attended", "contact")]),
        t("webinar.missed", "sites", "Someone misses a webinar they registered for", vec![fp("webinarId", "id"), fp("startsAt", "date")], vec![o("webinarId", "id")], vec![on("sites.webinar.missed", "contact")]),
        t(
            "invoice.paid",
            "payments",
            "An invoice is paid",
            vec![fp("invoiceId", "id"), fp("opportunityId", "id"), fp("amount", "money"), word("currency"), f("productIds", "list", FactSight::Plain)],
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
            vec![
                fp("paymentId", "id"),
                fp("amount", "money"),
                word("currency"),
                word("paidFor"),
                fp("depositPaid", "boolean"),
                fp("paidInFull", "boolean"),
                payments_words("instalment"),
                payments_words("number"),
                fp("invoiceId", "id"),
                fp("opportunityId", "id"),
                fp("orderId", "id"),
                fp("subscriptionId", "id"),
                fp("bookingId", "id"),
            ],
            vec![],
            vec![only(
                "payments.payment.succeeded",
                "contact",
                cat(vec![
                    vec![m(vec![("paymentId", or_record("paymentId")), ("amount", key("amountMicros"))])],
                    ["currency", "paidAt", "paidFor", "depositPaid", "paidInFull", "instalment", "number", "invoiceId", "opportunityId", "orderId", "subscriptionId", "bookingId"].map(k).to_vec(),
                ]),
            )],
        ),
        t(
            "invoice.payment-failed",
            "payments",
            "A payment of an invoice is refused, or its automatic payment fails",
            vec![fp("invoiceId", "id"), fp("opportunityId", "id"), payments_words("number"), fp("amount", "money"), word("currency"), word("reason")],
            vec![],
            vec![only("payments.invoice.payment-failed", "contact", vec![m(vec![("invoiceId", or_record("invoiceId"))]), k("opportunityId"), k("number"), k("amount"), k("currency"), k("reason")]), ev("payments.invoice.voided"), ev("payments.invoice.closed"), ev("payments.invoice.paid")],
        ),
        t(
            "invoice.changed",
            "payments",
            "An invoice is sent, part paid, overdue, voided or viewed, or what was left to pay is closed",
            vec![
                f("invoiceId", "id", module_sight("payments")),
                fp("opportunityId", "id"),
                word("change"),
                payments_words("number"),
                f("amount", "money", module_sight("payments")),
                f("amountDue", "money", module_sight("payments")),
                f("amountOverdue", "money", module_sight("payments")),
                payments_words("partOverdue"),
                f("dueOn", "date", module_sight("payments")),
            ],
            vec![req("change", "invoice-change"), o("productId", "id")],
            vec![
                ev("payments.invoice.sent"),
                ev("payments.invoice.partly-paid"),
                ev("payments.invoice.overdue"),
                ev("payments.invoice.voided"),
                ev("payments.invoice.closed"),
                ev("payments.invoice.viewed"),
                ev("payments.invoice.paid"),
            ],
        ),
        t(
            "estimate.changed",
            "payments",
            "An estimate is sent, viewed, accepted or declined",
            vec![f("estimateId", "id", module_sight("payments")), fp("opportunityId", "id"), word("change"), f("amount", "money", module_sight("payments"))],
            vec![req("change", "estimate-change"), o("productId", "id")],
            vec![ev("payments.estimate.sent"), ev("payments.estimate.viewed"), ev("payments.estimate.accepted"), ev("payments.estimate.declined"), ev("payments.estimate.withdrawn")],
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
                subscription("payments.subscription.cancelled", "ended", is(Value::Null), None),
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
            "Another app sends data to this trigger's web address. Steps read the paths listed in keep, such as customer.city as {{trigger.customer.city}}, and the mapped {{trigger.email}}, {{trigger.phone}} and {{trigger.name}}",
            vec![],
            vec![req("mapping", "mapping"), req("keep", "list"), req("mayAddContacts", "boolean"), req("requireSignature", "boolean"), o("secretHeader", "text"), o("onceBy", "text")],
            vec![ev(HOOK_EVENT)],
        ),
        t(
            "schedule",
            "workflows",
            "On a schedule, for everyone on a smart list, or without one for every Contact its filter matches",
            vec![fp("runAt", "date")],
            vec![req("every", "schedule"), o("date", "date"), o("days", "weekdays"), o("dayOfMonth", "day-of-month"), req("at", "time"), o("smartListId", "id")],
            vec![],
        ),
        t(
            "email.clicked",
            "email",
            "A link in an email is clicked",
            vec![fp("templateId", "id"), word("url"), fp("messageId", "id")],
            vec![o("templateId", "id"), o("link", "text")],
            vec![ev("email.clicked")],
        ),
        t("email.opened", "email", "An email is opened", vec![fp("messageId", "id"), fp("human", "boolean")], vec![], vec![ev("email.opened")]),
        t(
            "email.unsubscribed",
            "email",
            "A Contact unsubscribes from email",
            vec![fp("messageId", "id")],
            vec![],
            vec![only("email.unsubscribed", "contact", vec![k("emailId"), k("messageId"), k("method")])],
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
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title"), fp("signerIds", "list")],
            vec![o("templateId", "id")],
            vec![on("payments.document.completed", "contact")],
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
            "document.expired",
            "payments",
            "A document's last day to sign it passes without a recipient's signature",
            vec![fp("documentId", "id"), fp("templateId", "id"), payments_words("title"), fp("expiresOn", "date")],
            vec![o("templateId", "id")],
            vec![on("payments.document.expired", "contact")],
        ),
        t(
            "order.placed",
            "payments",
            "An order is placed",
            vec![
                fp("orderId", "id"),
                fp("amount", "money"),
                f("productIds", "list", FactSight::Plain),
                fp("deliveryDay", "date"),
                f("deliveryName", "text", fields(&["firstName", "lastName"])),
                f("deliveryPhone", "text", fields(&["phone"])),
                f("deliveryAddress", "text", fields(&["address"])),
                payments_words("deliveryNote"),
            ],
            vec![o("productId", "id")],
            vec![on("payments.order.placed", "contact")],
        ),
        t("order.fulfilled", "payments", "An order is fulfilled", vec![fp("orderId", "id"), payments_words("number")], vec![], vec![on("payments.order.fulfilled", "contact")]),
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
            "A checkout is left unfinished for an hour",
            vec![fp("checkoutId", "id"), fp("amount", "money"), word("items"), word("payUrl")],
            vec![],
            vec![
                only(
                    "payments.checkout.abandoned",
                    "contact",
                    vec![
                        m(vec![("checkoutId", or_record("checkoutId"))]),
                        k("amount"),
                        k("items"),
                        k("payUrl"),
                        k("formId"),
                        k("productIds"),
                        m(vec![("priceIds", read(|data, _| match data.get("priceIds") {
                            Some(v) if !v.is_null() => v.clone(),
                            _ => json!([]),
                        }))]),
                    ],
                ),
                ev("payments.order.placed"),
            ],
        ),
        t("page.viewed", "sites", "A page is viewed", vec![word("path"), word("url"), fp("verified", "boolean")], vec![req("path", "text"), o("includeUnverified", "boolean")], vec![ev("sites.page.viewed")]),
        t("cart.added", "sites", "A product is added to a cart", vec![fp("productId", "id"), fp("verified", "boolean")], vec![o("productId", "id"), o("includeUnverified", "boolean")], vec![on("sites.cart.added", "contact")]),
        t(
            "product.viewed",
            "sites",
            "A product is viewed",
            vec![fp("productId", "id"), word("url"), fp("verified", "boolean")],
            vec![o("productId", "id"), o("includeUnverified", "boolean")],
            vec![only("sites.product.viewed", "contact", vec![k("productId"), k("url"), k("viewId"), k("verified")])],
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
        visits("visits.low", "memberships.visits.low", "A Contact has one class visit left, of \"offerId\"; \"start\" is the class they just booked"),
        visits(
            "visits.ending",
            "memberships.visits.ending",
            "A Contact's class visits end in a week and \"left\" of them (empty: unlimited) are still there, of \"offerId\"; \"start\" is the end of the last day. Visits of a subscription don't count",
        ),
        visits(
            "visits.ended",
            "memberships.visits.ended",
            "A Contact has no class visits left: the last one, of \"offerId\", is booked or ran out of time. \"start\" is that class or that end; for days after it, wait until the appointment",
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
            vec![when(plus(CAMPAIGN_APPROVED, "none", vec![m(vec![("postId", key("campaignId")), ("decision", is(json!("approved")))])]), |data| {
                data.get("type").is_none_or(|kind| kind == "social")
            })],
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
            vec![fp("formId", "id"), f("formName", "text", module_sight("marketing")), answers(), fp("adId", "id"), f("adName", "text", module_sight("marketing")), fp("channelAccountId", "id")],
            vec![req("channelAccountId", "id"), o("formId", "id")],
            vec![plus("marketing.ad-lead.submitted", "contact", vec![k("formRef")])],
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
        t(
            "sentry.issue",
            "integrations",
            "A Sentry issue needs attention",
            vec![word("title"), word("project"), word("level"), word("link"), fp("people", "number"), word("change"), fp("issueId", "id")],
            vec![o("change", "issue-change"), o("project", "text"), o("level", "issue-level")],
            vec![on("integrations.sentry.issue", "record")],
        ),
        t(
            "linear.status-changed",
            "integrations",
            "A Linear issue made for a Ticket changes status",
            vec![word("number"), word("link"), word("status"), word("statusKind"), word("from"), word("team")],
            vec![o("statusKind", "linear-status"), o("team", "text")],
            vec![on("integrations.linear.status-changed", "record")],
        ),
        t(
            "asana.task-completed",
            "integrations",
            "An Asana task is completed",
            vec![word("title"), word("link"), fp("completedAt", "date"), word("project")],
            vec![req("project", "text")],
            vec![on("integrations.asana.task-completed", "none")],
        ),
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
        t(
            crate::agent_tool::TRIGGER,
            "workflows",
            "An AI agent uses this workflow as a tool while it talks: name and when say what it is offered as, inputs lists what it must give (each a name, a type of text, number, date, yes-no or choice with its options, required, and a description), read as {{trigger.inputs.<name>}}; looksUp true says that it changes nothing. The run may not wait, and every path ends in an answer-agent step",
            vec![fp("inputs", "object")],
            vec![o("name", "text"), o("when", "text"), o("inputs", "agent-inputs"), o("looksUp", "boolean")],
            vec![],
        ),
        t("app.event", "apps", "An App reports one of its trigger events", vec![fp("facts", "object")], vec![req("appId", "id"), req("key", "text")], vec![]),
    ]
});

pub static TRIGGER_BY_KIND: LazyLock<BTreeMap<&'static str, TriggerSpec>> = LazyLock::new(|| TRIGGER_CATALOGUE.iter().map(|spec| (spec.kind, spec.clone())).collect());

pub fn trigger_spec(kind: &str) -> Option<&'static TriggerSpec> {
    TRIGGER_BY_KIND.get(kind)
}

pub fn money_facts(kinds: &[String]) -> Vec<&'static str> {
    kinds.iter().filter_map(|kind| trigger_spec(kind)).flat_map(|spec| &spec.facts).filter(|fact| fact.type_ == "money").map(|fact| fact.name).collect()
}

pub fn in_money<'a>(path: &'a str, money: &[&str]) -> Option<&'a str> {
    path.strip_suffix(".money").filter(|fact| money.contains(fact))
}

pub fn fact_path_of(kind: &str, field: &str) -> Option<String> {
    let path = field.strip_prefix("trigger.").unwrap_or(field);
    let head = path.split('.').next().unwrap_or("");
    let named = trigger_spec(kind).is_some_and(|spec| spec.facts.iter().any(|f| f.name == head));
    if field.starts_with("trigger.") || named { Some(path.to_owned()) } else { None }
}

const ALWAYS_GIVEN: [&str; 4] = ["eventId", "at", "actor", "contactId"];

pub fn all_given(kind: &str, options: &serde_json::Map<String, Value>) -> Option<Vec<String>> {
    let spec = trigger_spec(kind)?;
    let own = ALWAYS_GIVEN.iter().map(|name| (*name).to_owned());
    if kind == "inbound-webhook" {
        return Some(with_said(crate::js::strings(options.get("keep")).into_iter().chain(["email", "phone", "name", "hook"].map(str::to_owned)).chain(own).collect()));
    }
    let mut out: Vec<String> = spec.facts.iter().map(|fact| fact.name.to_owned()).chain(own).collect();
    for source in &spec.from {
        let Source::Fires(Fires { only: Some(only), .. }) = source else { return None };
        for fact in only {
            match fact {
                Fact::Key(name) => out.push((*name).to_owned()),
                Fact::Map(pairs) => out.extend(pairs.iter().map(|(name, _)| (*name).to_owned())),
            }
        }
    }
    (!spec.from.is_empty()).then(|| with_said(out))
}

fn with_said(mut out: Vec<String>) -> Vec<String> {
    let said: Vec<String> = SAID.iter().filter(|(id_fact, ..)| out.iter().any(|name| name == id_fact)).flat_map(|(_, _, said)| said.iter().map(|(name, _)| (*name).to_owned())).collect();
    out.extend(said);
    out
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
        "appointment.booked" | "appointment.status-changed" | "appointment.cancelled" | "appointment.rescheduled" | "class.place-opened" => vec![r("calendarId", "calendar", "Calendar")],
        "opportunity.stage-entered" | "opportunity.stale" => vec![r("pipelineId", "pipeline", "Pipeline"), r("stageId", "other", "Pipeline stage")],
        "opportunity.status-changed" => vec![r("pipelineId", "pipeline", "Pipeline")],
        "form.submitted" => vec![r("formId", "form", "Form")],
        "review.received" => vec![r("sourceId", "other", "Review site")],
        "survey.answered" => vec![r("surveyId", "form", "Survey")],
        "quiz.scored" => vec![r("quizId", "form", "Quiz")],
        "webinar.attended" | "webinar.missed" => vec![r("webinarId", "other", "Webinar")],
        "invoice.paid" | "invoice.changed" | "estimate.changed" | "order.placed" | "product-review.submitted" | "cart.added" | "product.viewed" => vec![r("productId", "other", "Product")],
        "email.clicked" => vec![r("templateId", "template", "Email template")],
        "message.received" => vec![r("channelAccountId", "channel-account", "Channel account")],
        "call.ended" => vec![r("channelAccountId", "channel-account", "Phone number"), r("agentId", "other", "AI agent")],
        "ai-agent.handed-off" | "ai-agent.followed-up" => vec![r("agentId", "other", "AI agent")],
        "phone-menu.option" => vec![r("channelAccountId", "channel-account", "Phone number")],
        "phone-menu.reached" => vec![r("channelAccountId", "channel-account", "Phone number"), r("ivrId", "other", "Phone menu")],
        "social-comment.received" => vec![r("channelAccountId", "channel-account", "Social account")],
        "social-post.failed" => vec![r("channelAccountId", "other", "Social account")],
        "lead-form.submitted" => vec![r("channelAccountId", "other", "Ad account")],
        "schedule" => vec![r("smartListId", "other", "Smart list")],
        "trigger-link.clicked" => vec![r("linkId", "other", "Trigger link")],
        "offer.granted" => vec![r("offerId", "other", "Offer"), r("courseId", "other", "Course")],
        "course.completed" | "lesson.completed" | "course.started" => vec![r("courseId", "other", "Course")],
        "module.started" | "module.completed" => vec![r("courseId", "other", "Course"), r("moduleId", "other", "Course module")],
        "lesson.started" => vec![r("courseId", "other", "Course"), r("lessonId", "other", "Lesson")],
        "offer.removed" | "visits.low" | "visits.ending" | "visits.ended" => vec![r("offerId", "other", "Offer")],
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
        "wait" => &["happened", "timed-out"],
        "approval" => &["approved", "rejected", "no-answer"],
        "webhook" | "code" => &["success", "failure"],
        "channel-window" => &["open", "closed"],
        "charge" => &["paid", "failed", "unknown"],
        "ai" => &["success", "failure", "unsure"],
        "call" => &["answered", "voicemail", "busy", "user-no-answer", "no-answer"],
        "ai-call" => &["answered", "voicemail", "no-answer", "busy", "failed", "outside-hours"],
        "find-create" => &["found", "created", "several"],
        "find-opportunity" => &["found", "none"],
        _ => return None,
    })
}

pub fn step_summary(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "send" => "Sends the enrolled Contact a message on a Channel (a text answered with STOP, STOPALL, STOP ALL, END, CANCEL, QUIT, REVOKE, UNSUBSCRIBE or OPT OUT alone, or STOP with only ALL, MESSAGES or TEXTS after it, opts them out of texts, so those are no answers to ask for): a body (with a subject for email), an email written in HTML (html, a whole designed document too, in place of body), an email template (whose subject and text take the same merge fields as a body, such as {{trigger.start}} and {{trigger.manageLink}}), or an approved WhatsApp template (templateId) with its variables. WhatsApp delivers a body only within 24 hours of the Contact's last message, so give a WhatsApp step with a body the approved template that goes after them (fallbackTemplateId, with its variables).",
        "channel-window" => "Checks whether the network's reply window on a Channel (WhatsApp's 24 hours) is still open for the Contact; branches by id: open, closed.",
        "interactive" => "Sends a message with choices (a text answered with STOP, STOPALL, STOP ALL, END, CANCEL, QUIT, REVOKE, UNSUBSCRIBE or OPT OUT alone, or STOP with only ALL, MESSAGES or TEXTS after it, opts them out of texts, so none of those is a choice) and waits some minutes for the answer, on whichever Channel it comes; a reply that begins with a choice (or its number) gives that one, and its output keeps the choice and what else the reply said (comment); branches by id: choice-1 for the first of \"choices\", choice-2 for the second and so on, and no-answer. WhatsApp delivers the body only within 24 hours of the Contact's last message, so give a WhatsApp step the approved template that goes after them (fallbackTemplateId, with its variables), with the choices' own words on its reply buttons.",
        "comment-reply" => "Replies to the social comment that started the Enrollment: in public under it, in private to whoever wrote it, or both.",
        "call" => "Rings a User first (the Record's owner, or one named), then calls the Contact from a number; branches by id: answered, voicemail, busy, user-no-answer, no-answer.",
        "voicemail-drop" => "Calls the Contact from a number and leaves a recording if voicemail picks up; if a person answers, it hangs up. Their phone rings, so outside 8 am to 9 pm where they are the step waits.",
        "ai-call" => "An AI agent calls the Contact from a number and talks with them (it may update their details and book a meeting); the step waits for the call to end and keeps its outcome, seconds, the booking made (bookingId), the fields updated and the summary for later steps. The agent calls only once it is live with its voice on. Outside the hours in which the agent may call the Contact (its call settings) no call is placed: with nothing after its outside-hours branch the step waits for those hours by itself, else it takes that branch at once; branches by id: answered, voicemail, no-answer, busy, failed, outside-hours.",
        "phone-menu" => "Sends the call that started the Enrollment on to another option of its phone menu.",
        "notify" => "Tells Users (the owner, the followers, or Users named) with a Notification, and with a text to their own phone when asked. A Record with no owner has the business's Owner and Admins told instead.",
        "task" => "Adds a Task about the Record for its owner (with \"otherwise\" naming the User who gets it when the Record has no owner), a User named, or Users taking turns, due some time from now. For someone who no longer works here it goes to the owner instead, or to the business's Owner and Admins. The Task is there as soon as the step runs, and no later step closes it: for one that is needed only if something hasn't happened by a time, wait until that time and check before this step.",
        "manual-action" => "Queues a call to place or a text to send by hand to the Contact, in Conversations' Manual Actions, for their owner, a User named, or Users taking turns; a text's words fill as it is queued.",
        "tags" => "Adds tags to the Record, or removes them.",
        "copy-contact" => "Copies the enrolled Contact into the named destination business using its duplicate and required-field rules. The source keeps its activity and consent history. Do Not Disturb carries over.",
        "update" => "Changes the Record's fields: each change sets a field, clears it, copies another field into it, or adds an amount to a number or money field (\"add\"; a negative amount takes away), so sessions, visits and points can be counted.",
        "find-create" => "Finds a Record of a kind by one field, creates it when none matches, and links it to the enrolled Record; branches by id: found, created, several.",
        "assign" => "Sets or clears the Record's owner, or adds or removes followers; two or more Users named as owner take turns, each Record going to the one who has waited longest.",
        "note" => "Adds a note to the Record.",
        "delete" => "Moves the Record to the trash.",
        "opportunity" => "Adds an Opportunity for the Contact to a pipeline, or changes the one there (the one the payment, invoice, estimate or appointment that started the Enrollment belongs to, else the open one they are on, their own or the only one they were added to): its name (\"opportunityName\"; none names a new one after the Contact and keeps the name of one found), stage, status, value, owner and source; an appointment that started the Enrollment is linked to it; with \"action\": \"remove\", moves to the trash the one in the pipeline that started the Enrollment, itself or as above, else the one an earlier step added or changed there, and only without either all the Contact has there.",
        "book-appointment" => "Books the Contact on a Calendar at its next open time (\"when\": \"next-open\", within 62 days) or at the time given (\"when\": \"given\", \"start\" an instant or a merge field holding one), then sets the appointment's status when \"status\" names one; the appointment is the step's output.",
        "appointment-status" => "Sets an appointment's status (booked, confirmed, showed, no-show, cancelled or one of the Sub-account's own): the appointment that started the Enrollment (\"appointment\": \"trigger\"; the Contact's next upcoming one when no appointment did), or always their next upcoming one (\"next\"; that of the Opportunity a payment or invoice started the Enrollment for, when it has one), on \"calendarId\" when given, confirmed with it every other one a reminder went out for or that is on the same day; cancelled cancels it.",
        "review-request" => "Asks the Contact for a review by SMS, email or WhatsApp, with the review link, a chosen review site or a video collector.",
        "invoice" => "Makes an invoice, an estimate or a recurring invoice of the items given, and sends it to the Contact by email or text.",
        "charge" => "Charges the Contact's saved card an amount, or the amount a field holds; after a wait for an appointment that repeats, once for each date; branches by id: paid, failed, unknown.",
        "offer-access" => "Grants the Contact an Offer, or revokes it.",
        "badge" => "Awards the Contact a Client Portal badge, or takes it back.",
        "channel-access" => "Gives the Contact a community group's private channel, or takes them out of it; the Contact must be a Member of the channel's group to be given it.",
        "affiliate" => "Adds the Contact to an affiliate campaign, updates or removes them, refers them to the affiliate named, or records a sale for the affiliate of the campaign who referred them.",
        "webhook" => "Sends one HTTPS request to an outside address, with a credential when one is named, and keeps the answer (status, body) for later steps; branches by id: success, failure.",
        "workflow" => "Adds the Record to other workflows, removes it from the ones named, or removes it from every other workflow.",
        "approval" => "Asks the Users named to approve, and waits for an answer or for its hours to pass; branches by id: approved, rejected, no-answer.",
        "tool" => "Calls any tool a workflow may call (workflows.tools.list names them and gives their inputs), its input filled from merge fields, and keeps the output for later steps.",
        "app-action" => "Sends the fields chosen to an action an installed App registered, and keeps its answer for later steps.",
        "wait" => "Holds the Enrollment for a time (\"for\"); until a date, a weekday, a time of day or the next opening of a recurring window (\"until\"); until an event comes within a time (\"event\": the reply of the Contact or of a User, an opened email, a clicked trigger link, a completed Task, an appointment, the last class visit (\"visits-ended\", of \"offerId\" when given), the deposit (\"deposit-paid\") or the whole of an invoice (\"invoice-paid\")); the two payments look at the invoice itself, whoever pays it: the one that started the Enrollment or that a step before made, else those of the Opportunity, else the Contact's newest and those of their Opportunities; or until the Record meets a filter (\"conditions\"). A wait for the appointment (\"until\": { \"appointment\": { \"offsetMinutes\" } }) ends that long before or after its start; with a \"time\" beside it, at that hour in the appointment's time zone, whole days from its day: the evening before at six is offsetMinutes -1440 with time \"18:00\". An Enrollment that waits for its appointment follows it when it moves. If the date in the field a wait goes by is empty, the Enrollment stops there and goes on once it is filled in. \"advanceWindow\" beside \"for\" or \"until\" (not a recurring one): once the time is up it goes on only on these days (every day when left out) between \"opens\" and \"closes\", in the workflow's time zone. When the appointment waited for repeats, the steps after the wait run for each of its dates. An event and conditions go on by branches by id: happened, timed-out.",
        "if-else" => "Takes the first branch whose condition (a filter on the Record, the trigger or earlier steps) holds, and the last branch when none does. \"contains\" on what somebody wrote ({{trigger.body}}) means the whole word or phrase. An answer in somebody's own words (yes, no, maybe, late) is judged by an \"ai\" step whose task is \"decide\", never by a list of words.",
        "goto" => "Goes to the step named in \"target\".",
        "answer-agent" => "Tells the AI agent that used this workflow as a tool whether it worked (\"worked\": yes or no) and the rows given, each a name and a value of plain words and merge fields. Anyone who talks to the agent can hear them. It is the last step of its path.",
        "split" => "Takes one branch at random, each as likely as its percentage; the percentages add up to 100.",
        "ab-test" => "A split that also counts a goal per branch (a reply, a click or an appointment within some days), to name the winner.",
        "router" => "Takes the branch that lists the value (merge fields filled in), else the branch that lists none.",
        "loop" => "Runs the steps from \"body\" once for each item of the list \"over\" names, or \"times\" times, the item kept as {{steps.<its id>.item}}; a step of the body with no next goes back to the loop, which goes on to its own next after the last round.",
        "goal" => "A goal: an Enrollment that meets it (a tag on the Record, or an event; \"purchase\" is met when the Contact buys the Product in \"productId\", the Offer in \"offerId\", or anything when neither is named) jumps here, skipping the steps before it; one that reaches it unmet waits, goes on or ends, as \"whenUnmet\" says. It counts only for an Enrollment at a step that leads to it, so several goals stand one after the other. These events are all there are: a call is none, and the settings \"endOnReply\", \"endOnBooking\", \"endOnPayment\" and \"endOnTeam\" (a User writes, calls or answers a call) end a run without a goal.",
        "drip" => "Lets Enrollments on in batches: at most \"batchSize\" at a time, a new batch every \"every\" (minutes, hours or days); the first batch goes at once, and an Enrollment that arrives when the running batch is full waits for the next.",
        "formatter" => "Works a value out of its inputs with one operation (such as text.upper, number.add, number.subtract, number.multiply, number.divide, number.round, date.format or list.join), keeps it for later steps under the name in \"output\", and writes it to a field when \"writeTo\" names one.",
        "code" => "Runs JavaScript with its inputs filled from merge fields; source says how the code is written; the code reaches only the hosts it lists and reads only the credentials it names; branches by id: success, failure.",
        "find-opportunity" => "Finds the Opportunity the payment, invoice, estimate or appointment that started the Enrollment belongs to, else the one the Contact is on, their own or else the only one they were added to, of the status named (\"any\" for every status), in the pipeline and stage when they are named, and keeps its id, name, pipelineId, stageId and status for later steps ({{steps.<its id>.id}}); branches by id: found, none.",
        "conversation" => "Changes the Contact's conversations: marks them read or unread, closes or reopens them, or stars them or takes the star off.",
        "log-call" => "Logs a call made outside the phone system on the Contact: its direction, the number, when (when the step runs unless \"at\" says: an instant with its zone, or a date and time in the workflow's zone), how long, its outcome and a note.",
        "ai" => "Asks an AI model to summarise, translate, classify, extract, decide, write, do an agent task or make media, and writes the answer to a note or a field; branches by id: success, failure, and for a decision the branch the model chose or unsure. When AI cannot be reached the step is tried again for about an hour before it takes failure; without that branch the run stops in Needs attention.",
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
    if kind == "wait" && step.get("event").and_then(|e| e.get("kind")).and_then(Value::as_str).is_some_and(|event| crate::listen::PAID_WAITS.contains(&event)) {
        return vec!["payments.invoices.list"];
    }
    step_tools(kind).map(<[&str]>::to_vec).unwrap_or_default()
}

pub const CONTACT_FIELDS: [&str; 11] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "dateOfBirth", "address", "timeZone", "source"];

pub const SENDING_KINDS: [&str; 7] = ["send", "interactive", "call", "ai-call", "voicemail-drop", "review-request", "invoice"];

pub fn reaches_contact(step: &Value) -> bool {
    match step.get("kind").and_then(Value::as_str).unwrap_or("") {
        "send" => step.get("address").is_none_or(Value::is_null),
        "interactive" | "call" | "ai-call" | "voicemail-drop" | "review-request" => true,
        "tool" => matches!(step.get("tool").and_then(Value::as_str), Some("conversations.send" | "calls.start" | "voicemail-drops.send" | "review-requests.send" | "live-ai-agents.outbound.start")),
        _ => false,
    }
}

pub fn choice_limit(channel: &str) -> Option<usize> {
    Some(match channel {
        "whatsapp" => 3,
        "live-chat" => 10,
        "facebook" | "instagram" => 13,
        "telegram" => 10,
        "sms" | "mms" | "email" => 11,
        _ => return None,
    })
}
