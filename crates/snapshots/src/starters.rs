// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::seams::copying::{BindingKind, BindingNeed, Exported, Ref, stable_id};
use serde_json::{Value, json};
use madops_base::json::object_of as object;

pub struct StarterDef {
    pub id: &'static str,
    pub name: &'static str,
    pub business_type: &'static str,
    pub healthcare: bool,
    pub content: Vec<Exported>,
}

struct Parts {
    pipeline: (&'static str, &'static [&'static str]),
    calendar: (&'static str, i64),
    form: (&'static str, &'static [&'static str]),
    workflows: &'static [(&'static str, Plan, &'static str)],
}

#[derive(Clone, Copy)]
enum Plan {
    Answer,
    DayBefore,
    Rebook,
}

fn sid(starter: &str, item: &str) -> String {
    stable_id(&["starter", starter, item])
}

fn form_fields(questions: &[&str]) -> Vec<Value> {
    let mut fields = vec![
        json!({ "key": "name", "label": "Name", "type": "text", "mapTo": "contact.name" }),
        json!({ "key": "phone", "label": "Phone", "type": "phone", "mapTo": "contact.phone" }),
    ];
    fields.extend(questions.iter().map(|label| json!({ "label": label, "type": "text" })));
    fields
}

fn starter(id: &'static str, name: &'static str, business_type: &'static str, healthcare: bool, parts: Parts) -> StarterDef {
    let pipeline_id = sid(id, "pipeline");
    let (pipeline_name, stages) = parts.pipeline;
    let mut content = vec![
        Exported {
            kind: "pipeline".into(),
            source_id: pipeline_id.clone(),
            name: pipeline_name.into(),
            definition: object(json!({ "stages": stages.iter().enumerate().map(|(i, s)| json!({ "key": sid(id, &format!("stage-{i}")), "name": s })).collect::<Vec<_>>() })),
            refs: Vec::new(),
            bindings: Vec::new(),
            left: vec![],
        },
        Exported {
            kind: "calendar".into(),
            source_id: sid(id, "calendar"),
            name: parts.calendar.0.into(),
            definition: object(json!({ "durationMinutes": parts.calendar.1, "hostUserBinding": true })),
            refs: Vec::new(),
            bindings: vec![BindingNeed { kind: BindingKind::User, name: "user-to-book".into() }],
            left: vec![],
        },
        Exported {
            kind: "form".into(),
            source_id: sid(id, "form"),
            name: parts.form.0.into(),
            definition: object(json!({ "fields": form_fields(parts.form.1) })),
            refs: Vec::new(),
            bindings: Vec::new(),
            left: vec![],
        },
    ];
    for (i, (workflow, plan, text)) in parts.workflows.iter().enumerate() {
        let (type_, trigger, waits) = plan.parts(id);
        let stage = match plan {
            Plan::Answer => 0,
            Plan::DayBefore => stages.iter().position(|s| *s == "Booked").unwrap_or(0),
            Plan::Rebook => stages.len() - 1,
        };
        let next = waits.first().map_or(json!("text"), |s| s["id"].clone());
        let mut steps = vec![json!({ "id": "stage", "kind": "opportunity", "pipelineId": pipeline_id, "stageId": sid(id, &format!("stage-{stage}")), "next": next })];
        steps.extend(waits);
        steps.push(json!({ "id": "text", "kind": "send", "channel": "sms", "body": text, "next": null }));
        content.push(Exported {
            kind: "workflow".into(),
            source_id: sid(id, &format!("workflow-{i}")),
            name: (*workflow).into(),
            definition: object(json!({ "type": type_, "draft": { "triggers": [trigger], "steps": steps, "settings": { "reentry": true } } })),
            refs: vec![Ref { kind: "pipeline".into(), id: pipeline_id.clone() }],
            bindings: vec![BindingNeed { kind: BindingKind::PhoneNumber, name: "sending-number".into() }],
            left: vec![],
        });
    }
    StarterDef { id, name, business_type, healthcare, content }
}

impl Plan {
    fn parts(self, starter: &str) -> (&'static str, Value, Vec<Value>) {
        let trigger = |kind: &str, options: Value| json!({ "id": "trigger", "kind": kind, "options": options, "filter": null, "start": "stage" });
        let calendar = sid(starter, "calendar");
        match self {
            Self::Answer => ("informational:follow-up", trigger("form.submitted", json!({ "formId": sid(starter, "form") })), vec![]),
            Self::DayBefore => (
                "informational:appointments",
                trigger("appointment.booked", json!({ "calendarId": calendar })),
                vec![json!({ "id": "day-before", "kind": "wait", "until": { "appointment": { "offsetMinutes": -1440 } }, "next": "text" })],
            ),
            Self::Rebook => (
                "marketing",
                trigger("appointment.status-changed", json!({ "calendarId": calendar, "status": "showed" })),
                vec![
                    json!({ "id": "day-after", "kind": "wait", "for": { "amount": 1, "unit": "days" }, "next": "look" }),
                    json!({ "id": "look", "name": "Look for their next appointment", "kind": "tool", "tool": "calendars.bookings.list", "input": { "contactId": "{{contact.id}}" }, "next": "again" }),
                    json!({ "id": "again", "name": "Already booked again?", "kind": "if-else", "branches": [
                        { "id": "yes", "name": "Yes", "condition": { "field": "steps.look.bookings", "op": "not_empty" }, "next": null },
                        { "id": "no", "name": "No", "next": "six-weeks" },
                    ] }),
                    json!({ "id": "six-weeks", "kind": "wait", "event": { "kind": "appointment-booked", "within": { "amount": 41, "unit": "days" } }, "branches": [
                        { "id": "happened", "next": null },
                        { "id": "timed-out", "next": "text" },
                    ] }),
                ],
            ),
        }
    }
}

pub static STARTERS: LazyLock<Vec<StarterDef>> = LazyLock::new(|| {
    vec![
        starter(
            "plumbing",
            "Plumbing starter",
            "Plumbing",
            false,
            Parts {
                pipeline: ("Plumbing jobs", &["New request", "Quoted", "Booked", "Done"]),
                calendar: ("Service call", 60),
                form: ("Request a quote", &["What needs fixing"]),
                workflows: &[
                    ("New request follow-up", Plan::Answer, "Hi {{contact.first_name|there}}, thanks for your request. We will call you shortly to book a visit."),
                    ("Visit reminder", Plan::DayBefore, "Hi {{contact.first_name|there}}, a reminder: your plumber visits {{trigger.start}}. Reply here if you need to change it."),
                ],
            },
        ),
        starter(
            "dentist",
            "Dentist starter",
            "Dentist",
            false,
            Parts {
                pipeline: ("New patients", &["Enquiry", "Booked", "Seen"]),
                calendar: ("Check-up", 30),
                form: ("New patient enquiry", &["Preferred day"]),
                workflows: &[("Appointment reminder", Plan::DayBefore, "Hi {{contact.first_name|there}}, a reminder of your dental appointment: {{trigger.start}}. Reply here if you need to change it.")],
            },
        ),
        starter(
            "salon",
            "Salon starter",
            "Hair and beauty salon",
            false,
            Parts {
                pipeline: ("Bookings", &["Enquiry", "Booked", "Regular"]),
                calendar: ("Appointment", 45),
                form: ("Book an appointment", &["Service"]),
                workflows: &[("Rebook nudge", Plan::Rebook, "Hi {{contact.first_name|there}}, it has been a while. Reply here to book your next visit with us.")],
            },
        ),
        starter(
            "medical-clinic",
            "Medical clinic starter",
            "Medical clinic",
            true,
            Parts {
                pipeline: ("Patients", &["Referral", "Booked", "Seen"]),
                calendar: ("Consultation", 20),
                form: ("Patient referral", &[]),
                workflows: &[("Consultation reminder", Plan::DayBefore, "Hi {{contact.first_name|there}}, a reminder of your consultation: {{trigger.start}}. Reply here if you need to change it.")],
            },
        ),
    ]
});

pub fn offered() -> Vec<&'static StarterDef> {
    STARTERS.iter().filter(|s| !s.healthcare).collect()
}

pub fn starter_by_id(id: &str) -> Option<&'static StarterDef> {
    offered().into_iter().find(|s| s.id == id)
}
