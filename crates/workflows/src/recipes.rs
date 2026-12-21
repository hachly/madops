// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use serde_json::{Value, json};

fn trigger(kind: &str, options: Value) -> Value {
    json!([{ "id": "trigger", "kind": kind, "options": options, "filter": null, "start": "s1" }])
}

fn recipe(id: &str, name: &str, description: &str, type_: &str, triggers: Value, steps: Value) -> Value {
    json!({ "id": id, "name": name, "description": description, "type": type_, "definition": { "format": 1, "triggers": triggers, "steps": steps, "settings": {} } })
}

pub static RECIPES: LazyLock<Vec<Value>> = LazyLock::new(|| {
    vec![
        recipe(
            "missed-call-text-back",
            "Text back a missed call",
            "When a call to the business goes unanswered, the caller gets a text at once asking how you can help.",
            "informational:missed-calls",
            trigger("call.ended", json!({ "direction": "inbound", "outcome": "missed" })),
            json!([{ "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name}}, sorry we missed your call. How can we help? Reply here and we'll get back to you.", "next": null }]),
        ),
        recipe(
            "new-lead-follow-up",
            "Follow up a new lead",
            "A new Contact gets a text straight away and an email the next day, and their owner gets a Task to call them.",
            "informational:follow-up",
            trigger("contact.created", json!({})),
            json!([
                { "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name}}, thanks for getting in touch! We'll be in touch shortly.", "next": "s2" },
                { "id": "s2", "kind": "task", "title": "Call {{contact.first_name}} {{contact.last_name}}", "assignee": "owner", "dueIn": { "amount": 1, "unit": "hours" }, "next": "s3" },
                { "id": "s3", "kind": "wait", "for": { "amount": 1, "unit": "days" }, "next": "s4" },
                { "id": "s4", "kind": "send", "channel": "email", "subject": "Following up", "body": "Hi {{contact.first_name}},\n\nJust checking in after your enquiry. Is there anything we can help with?\n\nReply to this email and we'll pick it up.", "next": null }
            ]),
        ),
        recipe(
            "form-follow-up",
            "Answer a form",
            "Someone who fills in a form gets an email saying it arrived, and their owner gets a Task to follow up.",
            "informational:follow-up",
            trigger("form.submitted", json!({})),
            json!([
                { "id": "s1", "kind": "send", "channel": "email", "subject": "We got your message", "body": "Hi {{contact.first_name}},\n\nThanks for reaching out. We've got your details and will be in touch soon.", "next": "s2" },
                { "id": "s2", "kind": "task", "title": "Follow up the form from {{contact.first_name}}", "assignee": "owner", "dueIn": { "amount": 1, "unit": "days" }, "next": null }
            ]),
        ),
        recipe(
            "booking-thank-you",
            "Thank someone for booking",
            "A text as soon as an appointment is booked, so the customer knows it went through.",
            "informational:appointments",
            trigger("appointment.booked", json!({})),
            json!([{ "id": "s1", "kind": "send", "channel": "sms", "body": "Thanks for booking, {{contact.first_name}}! We look forward to seeing you. Reply here if you need to change anything.", "next": null }]),
        ),
        recipe(
            "review-after-visit",
            "Ask for a review after a visit",
            "Two hours after an appointment is marked as attended, the customer is asked for a review.",
            "informational:reviews",
            trigger("appointment.status-changed", json!({ "status": "showed" })),
            json!([
                { "id": "s1", "kind": "wait", "for": { "amount": 2, "unit": "hours" }, "next": "s2" },
                { "id": "s2", "kind": "review-request", "channel": "sms", "next": null }
            ]),
        ),
        recipe(
            "no-show-rebook",
            "Rebook a no-show",
            "When an appointment is marked as a no-show, the customer gets a friendly text offering another time.",
            "informational:appointments",
            trigger("appointment.status-changed", json!({ "status": "no-show" })),
            json!([{ "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name}}, we missed you today. Would you like to book another time? Just reply here.", "next": null }]),
        ),
        recipe(
            "payment-thank-you",
            "Thank a customer for paying",
            "An email thanking the customer as soon as an invoice is paid.",
            "informational:payments",
            trigger("invoice.paid", json!({})),
            json!([{ "id": "s1", "kind": "send", "channel": "email", "subject": "Thank you for your payment", "body": "Hi {{contact.first_name}},\n\nThanks, your payment came through. We appreciate your business.", "next": null }]),
        ),
        recipe(
            "hot-lead-alert",
            "Tell the owner about a hot lead",
            "Tagging a Contact \"hot-lead\" notifies their owner straight away.",
            "informational:alerts",
            trigger("tag.added", json!({ "tag": "hot-lead" })),
            json!([{ "id": "s1", "kind": "notify", "to": ["owner"], "title": "Hot lead: {{contact.first_name}} {{contact.last_name}}", "body": "Get in touch while they are keen.", "next": null }]),
        ),
    ]
});
