// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::Cell;

use serde_json::{Value, json};

pub const CLIENT_ROLE: &str = "Client";
pub const BUSINESS_ROLE: &str = "Business";

pub struct DocumentStarter {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub body: Value,
}

struct Fields {
    prefix: String,
    n: Cell<u32>,
}

impl Fields {
    fn field(&self, kind: &str, role: &str, label: &str, options: &[&str]) -> Value {
        self.n.set(self.n.get() + 1);
        json!({
            "type": "fillable",
            "attrs": { "id": format!("f{}{:03}", self.prefix, self.n.get()), "kind": kind, "role": role, "required": kind != "checkbox", "label": label, "options": options },
        })
    }
}

fn starter(id: &'static str, title: &'static str, description: &'static str, build: impl Fn(&Fields) -> Vec<Value>) -> DocumentStarter {
    let prefix: String = id.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).take(8).collect();
    let fields = Fields { prefix, n: Cell::new(0) };
    let content = build(&fields);
    DocumentStarter { id, title, description, body: json!({ "format": 1, "kind": "print", "body": [{ "type": "prose", "props": { "doc": { "type": "doc", "content": content } } }] }) }
}

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn bold(text: &str) -> Value {
    json!({ "type": "text", "text": text, "marks": [{ "type": "bold" }] })
}

enum Part {
    W(&'static str),
    N(Value),
}

fn p(parts: Vec<Part>) -> Value {
    let content: Vec<Value> = parts
        .into_iter()
        .map(|x| match x {
            Part::W(t) => words(t),
            Part::N(v) => v,
        })
        .collect();
    json!({ "type": "paragraph", "content": content })
}

fn h(level: u8, text: &str) -> Value {
    json!({ "type": "heading", "attrs": { "level": level }, "content": [words(text)] })
}

fn list(items: &[&'static str]) -> Value {
    let content: Vec<Value> = items.iter().map(|i| json!({ "type": "listItem", "content": [p(vec![Part::W(i)])] })).collect();
    json!({ "type": "bulletList", "content": content })
}

fn cell(type_: &str, text: &'static str) -> Value {
    json!({ "type": type_, "content": [p(vec![Part::W(text)])] })
}

fn signatures(f: &Fields) -> Vec<Value> {
    vec![
        h(2, "Signatures"),
        p(vec![Part::W("Client: "), Part::N(f.field("signature", CLIENT_ROLE, "", &[])), Part::W("  "), Part::N(f.field("date", CLIENT_ROLE, "", &[]))]),
        p(vec![Part::W("Business: "), Part::N(f.field("signature", BUSINESS_ROLE, "", &[])), Part::W("  "), Part::N(f.field("date", BUSINESS_ROLE, "", &[]))]),
    ]
}

pub fn document_starters() -> Vec<DocumentStarter> {
    vec![
        starter("service-agreement", "Service agreement", "The work, its price and payment, notice terms, and both sides signing.", |f| {
            let mut out = vec![
                h(1, "Service agreement"),
                p(vec![Part::W("This agreement is between {{business.name|our business}} and "), Part::N(bold("{{contact.first_name}} {{contact.last_name}}")), Part::W(".")]),
                h(2, "What we will do"),
                list(&["Describe the work here.", "Say when each part is delivered."]),
                h(2, "Price and payment"),
                json!({ "type": "lineItems" }),
                json!({ "type": "totals" }),
                h(2, "Terms"),
                p(vec![Part::W("Either side may end this agreement with 30 days written notice. Work done up to then is paid for.")]),
                p(vec![Part::N(f.field("checkbox", CLIENT_ROLE, "I have read and agree to these terms", &[]))]),
            ];
            out.extend(signatures(f));
            out
        }),
        starter("proposal", "Proposal", "A plan in steps, the investment, a preferred start date, and both sides signing.", |f| {
            let mut out = vec![
                h(1, "Proposal for {{contact.first_name}}"),
                p(vec![Part::W("Thank you for the chance to work with you. Here is what we suggest.")]),
                h(2, "The plan"),
                json!({
                    "type": "table",
                    "content": [
                        { "type": "tableRow", "content": [cell("tableHeader", "Step"), cell("tableHeader", "When")] },
                        { "type": "tableRow", "content": [cell("tableCell", "First step"), cell("tableCell", "Week 1")] },
                        { "type": "tableRow", "content": [cell("tableCell", "Second step"), cell("tableCell", "Week 2")] },
                    ],
                }),
                h(2, "Investment"),
                json!({ "type": "lineItems" }),
                json!({ "type": "totals" }),
                p(vec![Part::W("Preferred start: "), Part::N(f.field("dropdown", CLIENT_ROLE, "Start", &["As soon as possible", "Next month", "Later"]))]),
                json!({ "type": "pageBreak" }),
            ];
            out.extend(signatures(f));
            out
        }),
        starter("nda", "Non-disclosure agreement", "Both sides keep private what they share about their business, for two years.", |f| {
            let mut out = vec![
                h(1, "Non-disclosure agreement"),
                p(vec![
                    Part::W("{{business.name|We}} and "),
                    Part::N(bold("{{contact.first_name}} {{contact.last_name}}")),
                    Part::W(" agree to keep private what each shares with the other about their business."),
                ]),
                list(&[
                    "Private information is anything shared that is marked or understood as private.",
                    "It is used only for the work between us.",
                    "This lasts two years from the date signed.",
                ]),
                p(vec![Part::W("Company name: "), Part::N(f.field("text", CLIENT_ROLE, "Company name", &[]))]),
            ];
            out.extend(signatures(f));
            out
        }),
    ]
}
