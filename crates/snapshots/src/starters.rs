// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::json::JsonObject;
use madops_base::seams::copying::{BindingKind, BindingNeed, Exported, Ref, stable_id};
use serde_json::{Value, json};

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
    workflows: &'static [(&'static str, &'static str)],
}

fn sid(starter: &str, item: &str) -> String {
    stable_id(&["starter", starter, item])
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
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
        },
        Exported {
            kind: "calendar".into(),
            source_id: sid(id, "calendar"),
            name: parts.calendar.0.into(),
            definition: object(json!({ "durationMinutes": parts.calendar.1, "hostUserBinding": true })),
            refs: Vec::new(),
            bindings: vec![BindingNeed { kind: BindingKind::User, name: "user-to-book".into() }],
        },
        Exported {
            kind: "form".into(),
            source_id: sid(id, "form"),
            name: parts.form.0.into(),
            definition: object(json!({ "fields": form_fields(parts.form.1) })),
            refs: Vec::new(),
            bindings: Vec::new(),
        },
    ];
    for (i, (workflow, text)) in parts.workflows.iter().enumerate() {
        content.push(Exported {
            kind: "workflow".into(),
            source_id: sid(id, &format!("workflow-{i}")),
            name: (*workflow).into(),
            definition: object(json!({
                "type": "marketing",
                "draft": {
                    "triggers": [],
                    "steps": [
                        { "id": format!("opp{i}"), "kind": "opportunity", "pipelineId": pipeline_id, "stageId": sid(id, "stage-0"), "next": format!("sms{i}") },
                        { "id": format!("sms{i}"), "kind": "send", "channel": "sms", "body": text, "next": null },
                    ],
                },
            })),
            refs: vec![Ref { kind: "pipeline".into(), id: pipeline_id.clone() }],
            bindings: vec![BindingNeed { kind: BindingKind::PhoneNumber, name: "sending-number".into() }],
        });
    }
    StarterDef { id, name, business_type, healthcare, content }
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
                    ("New request follow-up", "Thanks for your request. We will call you shortly to book a visit."),
                    ("Visit reminder", "A reminder: your plumber visits tomorrow."),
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
                workflows: &[("Appointment reminder", "A reminder of your dental appointment tomorrow.")],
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
                workflows: &[("Rebook nudge", "It has been a while: book your next visit with us.")],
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
                workflows: &[("Consultation reminder", "A reminder of your consultation tomorrow.")],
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
