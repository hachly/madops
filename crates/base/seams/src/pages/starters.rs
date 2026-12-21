// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::json::JsonObject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::format::{Component, Document, FORMAT_VERSION, Kind};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Starter {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub document: Document,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

fn props(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

fn c(type_: &str, given: Value) -> Component {
    Component { type_: type_.into(), props: Some(props(given)), children: None }
}

fn holding(type_: &str, given: Value, children: Vec<Component>) -> Component {
    Component { type_: type_.into(), props: Some(props(given)), children: Some(children) }
}

fn doc(kind: Kind, body: Vec<Component>) -> Document {
    Document { format: FORMAT_VERSION, kind, body }
}

fn sale(title: &str, dates: &str, closing: &str) -> Vec<Component> {
    vec![
        holding(
            "page-header",
            json!({}),
            vec![holding(
                "columns",
                json!({}),
                vec![
                    holding("column", json!({}), vec![c("heading", json!({ "text": format!("{{{{sub_account.name|{title}}}}}"), "level": 2 }))]),
                    holding("column", json!({}), vec![c("text", json!({ "text": format!("{title} {{{{data.number|}}}}"), "align": "right" }))]),
                ],
            )],
        ),
        holding("page-footer", json!({}), vec![c("page-number", json!({ "align": "center" }))]),
        c("heading", json!({ "text": format!("{title} {{{{data.number|}}}}") })),
        c("text", json!({ "text": dates })),
        c("text", json!({ "text": "For: {{contact.full_name|}}" })),
        c("line-items", json!({})),
        c("totals", json!({})),
        c("text", json!({ "text": closing })),
    ]
}

fn logo() -> Component {
    c("logo", json!({ "align": "center" }))
}

fn heading(text: &str, level: i64) -> Component {
    c("heading", json!({ "text": text, "level": level }))
}

fn words(text: &str) -> Component {
    c("text", json!({ "text": text, "marks": true }))
}

fn button(text: &str, href: &str) -> Component {
    c("button", json!({ "text": text, "href": href, "align": "center" }))
}

fn footer() -> Component {
    c("footer", json!({ "text": "{{business.name|}}\nYou are getting this email because you are a customer of ours.", "marks": true }))
}

fn divider() -> Component {
    c("divider", json!({}))
}

fn ready(id: &str, name: &str, description: &str, subject: &str, body: Vec<Component>) -> Starter {
    Starter { id: id.into(), name: name.into(), kind: Kind::Email, document: doc(Kind::Email, body), description: Some(description.into()), subject: Some(subject.into()) }
}

fn plain(id: &str, name: &str, kind: Kind, body: Vec<Component>) -> Starter {
    Starter { id: id.into(), name: name.into(), kind, document: doc(kind, body), description: None, subject: None }
}

fn ready_emails() -> Vec<Starter> {
    vec![
        ready(
            "newsletter",
            "Monthly newsletter",
            "A few pieces of news, two side by side, and a way to book.",
            "What is new at {{business.name|our place}} this month",
            vec![
                logo(),
                heading("This month at {{business.name|our place}}", 1),
                words("Hi {{contact.first_name|there}},\n\nHere is a short round-up of what we have been working on, and what is coming up next."),
                divider(),
                holding(
                    "columns",
                    json!({}),
                    vec![
                        holding("column", json!({}), vec![heading("New this month", 2), words("We have added **evening appointments** on Thursdays until 8pm, so you can come by after work.")]),
                        holding("column", json!({}), vec![heading("Coming up", 2), words("Our open day is on the last Saturday of the month. Drop in for a chat and a coffee.")]),
                    ],
                ),
                divider(),
                heading("A tip from the team", 2),
                words("Small habits add up. Book your next visit before you leave, and we will send you a reminder the day before."),
                button("Book your next visit", "https://example.com/book"),
                c("social", json!({ "links": [] })),
                footer(),
            ],
        ),
        ready(
            "promotion",
            "Seasonal offer",
            "One offer up front, the products it covers, and a clear end date.",
            "{{contact.first_name|Hi}}, 20% off until Sunday",
            vec![
                logo(),
                heading("20% off, this week only", 1),
                words("Hi {{contact.first_name|there}},\n\nTo thank you for being a customer, everything below is **20% off until Sunday at midnight**. No code needed: the price you see at the till is the price you pay."),
                c("products", json!({ "items": [], "columns": "2", "button": "Shop now" })),
                button("See the whole range", "https://example.com/offers"),
                words("*The offer ends on Sunday at midnight and cannot be combined with other offers.*"),
                footer(),
            ],
        ),
        ready(
            "welcome",
            "Welcome",
            "A warm hello for someone who just joined, with what happens next.",
            "Welcome to {{business.name|the family}}, {{contact.first_name|friend}}",
            vec![
                logo(),
                heading("Welcome, {{contact.first_name|friend}}", 1),
                words("Thanks for joining us. We are a small team and we read every reply, so if you have a question, just answer this email."),
                heading("What happens next", 2),
                words("1. We will send you a short note when there is news worth your time.\n2. You can book a visit online whenever suits you.\n3. Call us on {{business.phone|our usual number}} if you would rather talk."),
                button("Book your first visit", "https://example.com/book"),
                c(
                    "faq",
                    json!({
                        "items": [
                            { "question": "How often will you email me?", "answer": "About once a month, and never more than twice." },
                            { "question": "Can I change what I get?", "answer": "Yes. Every email has a link at the bottom to choose what you hear about, or to stop." },
                        ],
                    }),
                ),
                footer(),
            ],
        ),
        ready(
            "appointment-reminder",
            "Appointment reminder",
            "A friendly reminder the day before, with a way to change the time.",
            "See you tomorrow, {{contact.first_name|there}}",
            vec![
                logo(),
                heading("A reminder about your appointment", 1),
                words("Hi {{contact.first_name|there}},\n\nThis is a quick reminder that you have an appointment with us **tomorrow**. Please arrive five minutes early so we can start on time."),
                button("Change or cancel", "https://example.com/book"),
                words("If you need to talk to us, call {{business.phone|the front desk}}. We look forward to seeing you."),
                footer(),
            ],
        ),
        ready(
            "review-request",
            "Review request",
            "Ask a happy customer for a review in one tap.",
            "How did we do, {{contact.first_name|there}}?",
            vec![
                logo(),
                heading("Thank you for visiting", 1),
                words("Hi {{contact.first_name|there}},\n\nWe hope everything went well. Reviews help other people find a business they can trust, and it only takes a minute."),
                c("review", json!({ "text": "How would you rate your visit?", "button": "Leave a review", "href": "https://example.com/review", "stars": true, "align": "center" })),
                words("Something not right? Just reply to this email and we will make it right."),
                footer(),
            ],
        ),
        ready(
            "reactivation",
            "We miss you",
            "Bring back a customer who has not visited in a while.",
            "It has been a while, {{contact.first_name|friend}}",
            vec![
                logo(),
                heading("We miss you, {{contact.first_name|friend}}", 1),
                words("It has been a while since your last visit, and a lot has changed. We would love to see you again.\n\nBook in the next two weeks and **your next visit is on us at 15% off**."),
                button("Book a visit", "https://example.com/book"),
                words("Not interested any more? You can choose what you hear from us using the link below."),
                footer(),
            ],
        ),
        ready(
            "holiday",
            "Holiday greetings",
            "Seasonal greetings with your opening hours over the holidays.",
            "Happy holidays from all of us at {{business.name|our team}}",
            vec![
                logo(),
                heading("Happy holidays", 1),
                words("Hi {{contact.first_name|there}},\n\nThank you for a wonderful year. From all of us at {{business.name|our team}}, we wish you and yours a restful break."),
                heading("Our holiday hours", 2),
                words("- Christmas Eve: open until 1pm\n- Christmas Day and Boxing Day: closed\n- New Year's Day: closed\n- From 2 January: our usual hours"),
                button("Book for the new year", "https://example.com/book"),
                footer(),
            ],
        ),
    ]
}

fn starters() -> Vec<Starter> {
    let mut out = vec![
        plain("invoice", "Invoice", Kind::Print, sale("Invoice", "Issued {{data.issuedOn|}}. Due {{data.dueOn|}}. {{data.status|}}", "{{data.note|Thank you for your business.}}")),
        plain("estimate", "Estimate", Kind::Print, {
            let mut body = sale("Estimate", "Issued {{data.issuedOn|}}. Valid until {{data.expiresOn|}}.", "{{data.note|We look forward to working with you.}}");
            body.push(c("signature", json!({ "signer": "Customer" })));
            body.push(c("signed-date", json!({ "signer": "Customer" })));
            body
        }),
        plain("receipt", "Receipt", Kind::Print, sale("Receipt", "Paid {{data.paidOn|}}. {{data.method|}}", "{{data.note|Thank you for your payment.}}")),
        plain(
            "receipt-email",
            "Receipt email",
            Kind::Email,
            vec![
                c("heading", json!({ "text": "Thanks for your payment" })),
                c("text", json!({ "text": "Hi {{contact.first_name|there}}, we received {{data.amount|your payment}}. Your receipt is ready." })),
                c("button", json!({ "text": "View your receipt", "href": "{{data.url|https://example.com}}" })),
                c("footer", json!({ "text": "{{sub_account.name|}}" })),
            ],
        ),
        plain(
            "notification-email",
            "Notification email",
            Kind::Email,
            vec![
                c("heading", json!({ "text": "{{data.title|You have an update}}" })),
                c("text", json!({ "text": "{{data.message|Something changed that you asked to hear about.}}" })),
                c("button", json!({ "text": "{{data.action|Open it}}", "href": "{{data.url|https://example.com}}" })),
                c("footer", json!({ "text": "{{sub_account.name|}}" })),
            ],
        ),
        plain(
            "blank-page",
            "Blank page",
            Kind::Web,
            vec![holding("section", json!({}), vec![c("heading", json!({ "text": "Welcome to {{sub_account.name|our site}}" })), c("text", json!({ "text": "Tell your visitors what you do." }))])],
        ),
    ];
    out.extend(ready_emails());
    out
}

pub static STARTERS: LazyLock<Vec<Starter>> = LazyLock::new(starters);

pub fn starter(id: &str) -> Option<&'static Starter> {
    STARTERS.iter().find(|s| s.id == id)
}
