// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::agent_tool::{ANSWER, TRIGGER, UNSET_SERVER};
use crate::definition::SLACK_POST;
use crate::schemas::FORMAT;

fn trigger(kind: &str, options: Value) -> Value {
    json!([{ "id": "trigger", "kind": kind, "options": options, "filter": null, "start": "s1" }])
}

fn recipe(id: &str, name: &str, description: &str, type_: &str, triggers: Value, steps: Value) -> Value {
    json!({ "id": id, "name": name, "description": description, "type": type_, "definition": { "format": FORMAT, "triggers": triggers, "steps": steps, "settings": {} } })
}

fn discord(text: &str) -> Value {
    json!([{ "id": "s1", "kind": "tool", "tool": "discord.messages.post", "input": { "connectionId": "", "channel": "", "text": text, "button": "{{record.id}}" }, "next": null }])
}

fn with_app(app: &str, mut recipe: Value) -> Value {
    recipe["needsApp"] = app.into();
    recipe
}

fn to_slack(text: &str) -> Value {
    json!([{ "id": "s1", "kind": "tool", "tool": SLACK_POST, "input": { "connectionId": "", "channel": "", "text": text, "button": "{{record.id}}" }, "next": null }])
}

fn stops_when(mut recipe: Value, ticks: &[&str]) -> Value {
    for tick in ticks {
        recipe["definition"]["settings"][*tick] = json!(true);
    }
    recipe
}

const IN_TOUCH: [&str; 4] = ["endOnReply", "endOnBooking", "endOnPayment", "endOnTeam"];

pub static RECIPES: LazyLock<Vec<Value>> = LazyLock::new(|| {
    vec![
        recipe(
            "check-on-your-server",
            "Check something on your server",
            "Your AI agent asks your server and tells the answer.",
            "informational:follow-up",
            trigger(
                TRIGGER,
                json!({
                    "name": "Free places",
                    "when": "When someone asks if there is a free place",
                    "looksUp": true,
                    "inputs": [
                        { "name": "date", "type": "date", "required": true, "description": "The day they want to come" },
                        { "name": "people", "type": "number", "required": true, "description": "How many people are coming" }
                    ]
                }),
            ),
            json!([
                { "id": "s1", "kind": "webhook", "name": "Ask your server", "method": "GET", "url": format!("{UNSET_SERVER}/free?date={{{{trigger.inputs.date}}}}&people={{{{trigger.inputs.people}}}}"), "branches": [{ "id": "success", "next": "s2" }, { "id": "failure", "next": "s3" }] },
                { "id": "s2", "kind": ANSWER, "worked": "yes", "rows": [{ "name": "Answer", "value": "{{steps.s1.body}}" }] },
                { "id": "s3", "kind": ANSWER, "worked": "no", "rows": [] }
            ]),
        ),
        recipe(
            "missed-call-text-back",
            "Text back a missed call",
            "When a call to the business goes unanswered, the caller gets a text at once asking how you can help. Calling again within the hour does not send another.",
            "informational:missed-calls",
            trigger("call.ended", json!({ "direction": "inbound", "outcome": "missed" })),
            json!([{ "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, sorry we missed your call. How can we help? Reply here and we'll get back to you.", "next": "s2" }, { "id": "s2", "kind": "wait", "for": { "amount": 1, "unit": "hours" }, "next": null }]),
        ),
        with_app(
            "notion",
            recipe(
                "form-to-notion",
                "Add form answers to Notion",
                "Everyone who fills in a form gets their own page in a Notion database you choose.",
                "informational:follow-up",
                trigger("form.submitted", json!({})),
                json!([{ "id": "s1", "kind": "tool", "tool": "notion.pages.create", "input": { "connectionId": "", "database": "", "columns": [] }, "next": null }]),
            ),
        ),
        stops_when(json!({
            "id": "new-lead-follow-up",
            "name": "Follow up a new lead",
            "description": "A new enquiry by form or message is answered at once, by text or by email. Whoever then stays quiet for a day, missed callers too, gets one follow-up, and their owner a Task to call. It stops as soon as they reply, book, pay or hear from your team.",
            "type": "informational:follow-up",
            "definition": {
                "format": FORMAT,
                "triggers": [
                    { "id": "form", "kind": "form.submitted", "options": {}, "filter": null, "start": "s1" },
                    { "id": "message", "kind": "message.received", "options": { "firstOnly": true }, "filter": null, "start": "s1" },
                    { "id": "call", "kind": "call.ended", "options": { "direction": "inbound", "outcome": "missed" }, "filter": null, "start": "s4" }
                ],
                "steps": [
                    { "id": "s1", "name": "Has a phone?", "kind": "if-else", "branches": [
                        { "id": "phone", "name": "Yes", "condition": { "field": "phone", "op": "not_empty" }, "next": "s2" },
                        { "id": "email", "name": "No", "next": "s3" }
                    ] },
                    { "id": "s2", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, thanks for getting in touch! We'll get back to you shortly.", "next": "s4" },
                    { "id": "s3", "kind": "send", "channel": "email", "subject": "We got your message", "body": "Hi {{contact.first_name|there}},\n\nThanks for getting in touch. We'll get back to you shortly.", "next": "s4" },
                    { "id": "s4", "kind": "wait", "for": { "amount": 1, "unit": "days" }, "next": "s5" },
                    { "id": "s5", "name": "Has a phone?", "kind": "if-else", "branches": [
                        { "id": "phone", "name": "Yes", "condition": { "field": "phone", "op": "not_empty" }, "next": "s6" },
                        { "id": "email", "name": "No", "next": "s7" }
                    ] },
                    { "id": "s6", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, is there still anything we can help with? Reply here and we'll pick it up.", "next": "s8" },
                    { "id": "s7", "kind": "send", "channel": "email", "subject": "Following up", "body": "Hi {{contact.first_name|there}},\n\nIs there still anything we can help with? Reply to this email and we'll pick it up.", "next": "s8" },
                    { "id": "s8", "kind": "task", "title": "Call {{contact.name|the new lead}}", "assignee": "owner", "dueIn": { "amount": 1, "unit": "hours" }, "next": null }
                ],
                "settings": { "reentry": false }
            }
        }), &IN_TOUCH),
        recipe(
            "booking-thank-you",
            "Confirm and remind about an appointment",
            "A text as soon as an appointment is booked, another the day before and one an hour before. Moving the appointment moves them, and cancelling stops them.",
            "informational:appointments",
            trigger("appointment.booked", json!({})),
            json!([
                { "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, you're booked for {{trigger.start}}. Reply here if you need to change anything.", "next": "s2" },
                { "id": "s2", "kind": "wait", "until": { "appointment": { "offsetMinutes": -1440 } }, "next": "s3" },
                { "id": "s3", "kind": "send", "channel": "sms", "body": "A reminder of your appointment: {{trigger.start}}. Reply here if you can't make it.", "next": "s4" },
                { "id": "s4", "kind": "wait", "until": { "appointment": { "offsetMinutes": -60 } }, "next": "s5" },
                { "id": "s5", "kind": "send", "channel": "sms", "body": "See you in an hour!", "next": null }
            ]),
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
            "When an appointment is marked as a no-show, the customer gets a friendly text with a link to pick another time.",
            "informational:appointments",
            trigger("appointment.status-changed", json!({ "status": "no-show" })),
            json!([
                { "id": "s1", "kind": "tool", "tool": "calendars.links.create", "input": { "calendarId": "{{trigger.calendarId}}", "contactId": "{{contact.id}}" }, "next": "s2" },
                { "id": "s2", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, we missed you today. Would you like another time? Pick one here: {{steps.s1.url}}", "next": null }
            ]),
        ),
        stops_when(recipe(
            "estimate-nudge",
            "Follow up an estimate",
            "Three days and seven days after an estimate is sent, the customer is asked about it. It stops once they accept, decline, reply, pay or hear from your team.",
            "informational:payments",
            trigger("estimate.changed", json!({ "change": "sent" })),
            json!([
                { "id": "s1", "kind": "wait", "for": { "amount": 3, "unit": "days" }, "next": "s2" },
                { "id": "s2", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, do you have any questions about the estimate we sent? Just reply here.", "next": "s3" },
                { "id": "s3", "kind": "wait", "for": { "amount": 4, "unit": "days" }, "next": "s4" },
                { "id": "s4", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, your estimate is still open. Would you like to go ahead?", "next": null }
            ]),
        ), &["endOnReply", "endOnPayment", "endOnTeam"]),
        recipe(
            "birthday",
            "Wish a happy birthday",
            "At 9:00 on their birthday, where they live, the customer gets a text.",
            "marketing",
            trigger("record.date", json!({ "field": "dateOfBirth", "yearly": true, "offsetDays": 0, "at": "09:00" })),
            json!([{ "id": "s1", "kind": "send", "channel": "sms", "body": "Happy birthday, {{contact.first_name|from all of us}}! Have a lovely day.", "next": null }]),
        ),
        json!({
            "id": "recall-lapsed",
            "name": "Invite back customers after 6 months",
            "description": "Every Monday, customers whose last appointment was six months ago and who have nothing booked get a text offering a new time.",
            "type": "marketing",
            "definition": {
                "format": FORMAT,
                "triggers": [{
                    "id": "trigger",
                    "kind": "schedule",
                    "options": { "every": "weekly", "days": ["mon"], "at": "10:00" },
                    "filter": { "all": [
                        { "field": "lastVisitAt", "op": "more_than_days_ago", "value": 180 },
                        { "field": "lastVisitAt", "op": "in_last_days", "value": 187 },
                        { "field": "nextVisitAt", "op": "empty" }
                    ] },
                    "start": "s1"
                }],
                "steps": [{ "id": "s1", "kind": "send", "channel": "sms", "body": "Hi {{contact.first_name|there}}, it's been six months since we last saw you. Would you like to book your next visit? Reply here and we'll find a time.", "next": null }],
                "settings": { "reentry": true }
            }
        }),
        recipe(
            "payment-thank-you",
            "Thank a customer for paying",
            "An email thanking the customer as soon as an invoice is paid.",
            "informational:payments",
            trigger("invoice.paid", json!({})),
            json!([{ "id": "s1", "kind": "send", "channel": "email", "subject": "Thank you for your payment", "body": "Hi {{contact.first_name|there}},\n\nThanks, your payment came through. We appreciate your business.", "next": null }]),
        ),
        recipe(
            "left-basket",
            "Bring back a basket left unpaid",
            "Someone who gives their email at checkout and leaves without paying gets an email an hour later with what was in it and a link back. It is marketing, so nobody who opted out gets it.",
            "marketing",
            trigger("checkout.abandoned", json!({})),
            json!([{ "id": "s1", "kind": "send", "channel": "email", "subject": "You left something behind", "body": "Hi {{contact.first_name|there}},\n\nYour basket is still here: {{trigger.items}}.\n\nPick up where you left off: {{trigger.payUrl}}", "next": null }]),
        ),
        recipe(
            "hot-lead-alert",
            "Tell the owner about a hot lead",
            "Tagging a Contact \"hot-lead\" notifies their owner straight away.",
            "informational:alerts",
            trigger("tag.added", json!({ "kind": "contact", "tag": "hot-lead" })),
            json!([{ "id": "s1", "kind": "notify", "to": ["owner"], "title": "Hot lead: {{contact.name|no name yet}}", "body": "Get in touch while they are keen.", "next": null }]),
        ),
        recipe(
            "slack-new-lead",
            "Tell a Slack channel about a new lead",
            "When someone fills in a form, your team's Slack channel hears at once, with a button that opens the Contact.",
            "informational:alerts",
            trigger("form.submitted", json!({})),
            to_slack("New lead: {{contact.name|no name yet}}\n{{contact.email}} {{contact.phone}}"),
        ),
        recipe(
            "slack-missed-sla",
            "Tell a Slack channel about a missed SLA",
            "When a Ticket misses an SLA target, your team's Slack channel hears at once, with a button that opens the Ticket.",
            "informational:alerts",
            trigger("ticket.sla-missed", json!({})),
            to_slack("A Ticket missed its {{trigger.target}} target.\nPriority: {{trigger.priority}}\nDue: {{trigger.dueAt}}"),
        ),
        with_app(
            "discord",
            recipe(
                "discord-new-form",
                "Post new forms to Discord",
                "When someone fills in a form, your Discord channel hears who, with a button that opens the Contact.",
                "informational:alerts",
                trigger("form.submitted", json!({})),
                discord("New form from {{contact.name|someone new}}"),
            ),
        ),
        with_app(
            "discord",
            recipe(
                "discord-new-appointment",
                "Post new appointments to Discord",
                "When an appointment is booked, your Discord channel hears who and when, with a button that opens the Contact.",
                "informational:alerts",
                trigger("appointment.booked", json!({})),
                discord("{{contact.name|Someone}} booked an appointment for {{trigger.start}}"),
            ),
        ),
        with_app(
            "discord",
            recipe(
                "discord-new-payment",
                "Post payments to Discord",
                "When a payment comes in, your Discord channel hears who paid and how much, with a button that opens the Contact.",
                "informational:alerts",
                trigger("payment.received", json!({})),
                discord("{{contact.name|Someone}} paid {{trigger.amount}}"),
            ),
        ),
    ]
});
