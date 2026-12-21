// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::ids::new_id;
use madops_base::json::JsonObject;
use serde_json::{Map, Value, json};

use crate::format::{Files, SITE_FILE, STYLE_FILE, TOKEN_NAME, empty_site, keys, page_path, write_json};

pub fn brand_tokens(tokens: &Value) -> JsonObject {
    let mut out = JsonObject::new();
    if let Value::Object(tokens) = tokens {
        for name in keys(tokens) {
            if let Some(Value::String(value)) = tokens.get(&name)
                && !value.is_empty()
            {
                out.insert(name, Value::String(value.clone()));
            }
        }
    }
    out
}

fn section(children: Vec<Value>, id: Option<&str>) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("section"));
    if let Some(id) = id {
        out.insert("props".into(), json!({ "id": id }));
    }
    out.insert("children".into(), Value::Array(children));
    Value::Object(out)
}

fn heading(text: &str, level: i64) -> Value {
    json!({ "type": "heading", "props": { "text": text, "level": level } })
}

fn text(value: &str) -> Value {
    json!({ "type": "text", "props": { "text": value } })
}

fn button(label: &str, href: &str) -> Value {
    json!({ "type": "button", "props": { "text": label, "href": href } })
}

fn page(body: Vec<Value>) -> Value {
    json!({ "format": 1, "kind": "web", "body": body })
}

#[derive(Clone, Debug)]
pub struct StartPage {
    pub name: String,
    pub path: String,
    pub file: Value,
}

fn start(name: &str, path: &str, file: Value) -> StartPage {
    StartPage { name: name.to_owned(), path: path.to_owned(), file }
}

fn blank(type_: &str, name: &str, project_id: &str) -> Vec<StartPage> {
    match type_ {
        "funnel" => vec![start("Step 1", "/", page(vec![section(vec![heading(name, 1), text("Tell visitors what they get."), button("Continue", "#next")], Some("hero"))]))],
        "webinar" => vec![
            start(
                "Registration",
                "/",
                page(vec![section(
                    vec![
                        heading(name, 1),
                        text("A free online session. Pick the time that suits you and save your seat: we will email your personal link to join."),
                        json!({ "type": "webinar-register", "props": { "next": "/confirmed" } }),
                    ],
                    Some("hero"),
                )]),
            ),
            start("Confirmation", "/confirmed", page(vec![section(vec![heading("You are registered", 1), json!({ "type": "webinar-confirmation", "props": {} })], None)])),
            start("Watch", "/watch", page(vec![section(vec![heading(name, 1), json!({ "type": "webinar-watch", "props": {} })], None)])),
        ],
        "form" | "survey" | "quiz" => vec![start(name, "/", page(vec![section(vec![json!({ "type": "form", "props": { "formId": project_id } })], None)]))],
        "blog" => vec![start("Blog", "/", page(vec![section(vec![heading(name, 1), json!({ "type": "posts", "props": { "limit": 10 } })], Some("hero"))]))],
        "store" => vec![start("Shop", "/", page(vec![section(vec![heading(name, 1), json!({ "type": "products", "props": { "limit": 24 } })], Some("hero"))]))],
        _ => vec![start("Home", "/", page(vec![section(vec![heading(name, 1), text("Welcome.")], Some("hero"))]))],
    }
}

pub struct Template {
    pub id: &'static str,
    pub name: &'static str,
    pub type_: &'static str,
    pub description: &'static str,
    pub form: Option<TemplateForm>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TemplateForm {
    Contact,
    SignUp,
}

pub const TEMPLATES: [Template; 4] = [
    Template { id: "lead-magnet-funnel", name: "Lead magnet funnel", type_: "funnel", description: "An opt-in page with a sign-up form and a thank-you page.", form: Some(TemplateForm::SignUp) },
    Template { id: "local-business", name: "Local service", type_: "website", description: "Home, services and a contact page with a quote form, for a trade or local service.", form: Some(TemplateForm::Contact) },
    Template { id: "professional-services", name: "Consultant or advisor", type_: "website", description: "Home, about and a contact page with a booking request form, for a consultant, coach or advisor.", form: Some(TemplateForm::Contact) },
    Template { id: "cafe", name: "Café or restaurant", type_: "website", description: "Home, menu and a visit page with your address and a contact form, for a café, bakery or restaurant.", form: Some(TemplateForm::Contact) },
];

#[derive(Clone, Debug, Default)]
pub struct Business {
    pub name: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub address: Option<String>,
}

impl Business {
    fn reach(&self) -> String {
        [self.phone.as_ref().map(|p| format!("Call {p}")), self.email.as_ref().map(|e| format!("email {e}")), self.address.as_ref().map(|a| format!("visit {a}"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }
    fn contact_line(&self, ask: &str) -> String {
        let reach = self.reach();
        if reach.is_empty() { ask.to_owned() } else { format!("{reach}, or {}", lower_first(ask)) }
    }
    fn footer_text(&self) -> String {
        [self.phone.clone(), self.email.clone(), self.address.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_lowercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn block(kind: &str, props: Value) -> Value {
    json!({ "type": kind, "props": props })
}

fn links(items: &[(&str, &str)]) -> Value {
    Value::Array(items.iter().map(|(label, href)| json!({ "label": label, "href": href })).collect())
}

fn header(b: &Business, nav: &[(&str, &str)], action: (&str, &str)) -> Value {
    block("header", json!({ "name": b.name, "links": links(nav), "buttonText": action.0, "buttonHref": action.1 }))
}

fn footer(b: &Business, nav: &[(&str, &str)]) -> Value {
    block("footer", json!({ "name": b.name, "text": b.footer_text(), "links": links(nav) }))
}

fn cards(title: &str, columns: &str, items: &[(&str, &str, &str)]) -> Value {
    let items: Vec<Value> = items.iter().map(|(icon, title, text)| json!({ "icon": icon, "title": title, "text": text })).collect();
    block("features", json!({ "title": title, "columns": columns, "items": items }))
}

fn steps(title: &str, items: &[(&str, &str)], action: (&str, &str)) -> Value {
    let items: Vec<Value> = items.iter().map(|(title, text)| json!({ "title": title, "text": text })).collect();
    block("steps", json!({ "title": title, "items": items, "buttonText": action.0, "buttonHref": action.1 }))
}

fn faq(title: &str, items: &[(&str, &str)]) -> Value {
    let items: Vec<Value> = items.iter().map(|(question, answer)| json!({ "question": question, "answer": answer })).collect();
    block("faq", json!({ "title": title, "items": items }))
}

fn cta(title: &str, text: &str, action: (&str, &str)) -> Value {
    block("cta", json!({ "title": title, "text": text, "buttonText": action.0, "buttonHref": action.1 }))
}

fn hero(eyebrow: &str, headline: &str, subheadline: &str, first: (&str, &str), second: (&str, &str)) -> Value {
    block("hero", json!({ "eyebrow": eyebrow, "headline": headline, "subheadline": subheadline, "layout": "centered", "buttonText": first.0, "buttonHref": first.1, "secondaryText": second.0, "secondaryHref": second.1 }))
}

fn form_hero(eyebrow: &str, headline: &str, subheadline: &str, form_id: Option<&str>) -> Value {
    let mut node = block("hero", json!({ "eyebrow": eyebrow, "headline": headline, "subheadline": subheadline, "layout": "split" }));
    if let Some(id) = form_id {
        node["children"] = json!([{ "type": "form", "props": { "formId": id } }]);
    }
    node
}

pub fn template_pages(id: &str, b: &Business, form_id: Option<&str>) -> Vec<StartPage> {
    let name = b.name.as_str();
    match id {
        "lead-magnet-funnel" => vec![
            start(
                "Opt-in",
                "/",
                page(vec![form_hero("Free guide", "Get the free guide", &format!("Leave your name and email and {name} will send it straight away. You can unsubscribe at any time."), form_id)]),
            ),
            start(
                "Thank you",
                "/thank-you",
                page(vec![hero("", "Thank you: check your inbox", "Your guide is on its way. If it has not arrived in a few minutes, look in your spam folder.", ("Back to the start", "/"), ("", ""))]),
            ),
        ],
        "professional-services" => {
            let nav = [("About", "/about"), ("Contact", "/contact")];
            let book = ("Book a call", "/contact");
            vec![
                start(
                    "Home",
                    "/",
                    page(vec![
                        header(b, &nav, book),
                        hero("", &format!("Clear, practical advice from {name}"), "Help for owners who want to make good decisions and get on with running their business.", book, ("About us", "/about")),
                        cards("How we help", "3", &[("chart", "See where you stand", "We look at how things run today and what is holding you back."), ("sparkle", "Make a plan", "You get a short plan with clear priorities, in plain words."), ("rocket", "Put it into practice", "We help you act on it and check in as things change.")]),
                        steps("Working together", &[("A first conversation", "Tell us what you want to change. No cost and no obligation."), ("A clear proposal", "You see the scope and fee before anything starts."), ("Regular check-ins", "We keep you up to date and adjust as we go.")], book),
                        cta("Let us talk about what you need", "Book a call and we will find a time that suits you.", book),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "About",
                    "/about",
                    page(vec![
                        header(b, &nav, book),
                        hero("", &format!("About {name}"), "Who we are, how we work and what we care about.", book, ("", "")),
                        cards("How we work", "2", &[("chat", "Plain words", "No jargon: you always know what we recommend and why."), ("users", "Your goals first", "We start from what you want to achieve, not from a standard package."), ("shield", "Honest advice", "If we are not the right fit for you, we will say so."), ("money", "Clear costs", "You agree the scope and fee before any work starts.")]),
                        cta("Ready to talk?", "Book a call and tell us where you want to get to.", book),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "Contact",
                    "/contact",
                    page(vec![header(b, &nav, book), form_hero("Contact", "Book a call", &b.contact_line("Send us a message with a little about what you need and we will suggest a time."), form_id), footer(b, &nav)]),
                ),
            ]
        }
        "cafe" => {
            let nav = [("Menu", "/menu"), ("Visit us", "/visit")];
            let visit = ("Plan your visit", "/visit");
            vec![
                start(
                    "Home",
                    "/",
                    page(vec![
                        header(b, &nav, visit),
                        hero("", &format!("Good food and a warm welcome at {name}"), "Drop in for breakfast, lunch or a coffee with friends.", ("See the menu", "/menu"), visit),
                        cards("What to expect", "3", &[("leaf", "Made in our kitchen", "Food we cook and bake ourselves, with seasonal ingredients."), ("heart", "A friendly welcome", "Come as you are: everyone is welcome."), ("home", "Room to stay a while", "Comfortable seats, good coffee and no rush.")]),
                        cta("Come and see us", "Find our opening times and how to get here.", visit),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "Menu",
                    "/menu",
                    page(vec![
                        header(b, &nav, visit),
                        hero("", "Our menu", "A taste of what we serve. Ask about today's specials when you visit.", visit, ("", "")),
                        cards("", "3", &[("clock", "Breakfast", "Eggs, toast, pastries and porridge, served all morning."), ("leaf", "Lunch", "Soups, salads and sandwiches made fresh each day."), ("heart", "Drinks and treats", "Coffee, tea, cold drinks and something sweet.")]),
                        cta("Hungry yet?", "We would love to see you.", visit),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "Visit us",
                    "/visit",
                    page(vec![header(b, &nav, ("See the menu", "/menu")), form_hero("Visit us", "Visit or get in touch", &b.contact_line("Send us a message about bookings for groups, allergies or anything else."), form_id), footer(b, &nav)]),
                ),
            ]
        }
        _ => {
            let nav = [("Services", "/services"), ("Contact", "/contact")];
            let quote = ("Get a quote", "/contact");
            vec![
                start(
                    "Home",
                    "/",
                    page(vec![
                        header(b, &nav, quote),
                        hero("", &format!("Friendly, reliable help from {name}"), "Tell us what you need and we will come back with a clear quote. No pressure and no jargon.", quote, ("See our services", "/services")),
                        cards("Why people choose us", "3", &[("chat", "Straight answers", "We explain what needs doing and what it costs before we start."), ("shield", "Done properly", "Careful work, and we leave the place tidy."), ("calendar", "Times that suit you", "Pick a time that fits around your day.")]),
                        steps("How it works", &[("Tell us what you need", "Send a short message or give us a call."), ("Get a clear quote", "We reply with what we would do and the price."), ("We get it done", "At a time that suits you.")], quote),
                        cta("Ready when you are", "Send us a message and we will get back to you with a quote.", quote),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "Services",
                    "/services",
                    page(vec![
                        header(b, &nav, quote),
                        hero("", "Our services", "What we do, how it works and what to expect.", quote, ("", "")),
                        cards("", "2", &[("bolt", "Repairs", "Fixing what is broken, quickly and properly."), ("home", "Installations", "New fittings put in safely and neatly."), ("check", "Regular maintenance", "Checks and servicing that stop small problems growing."), ("chat", "Advice", "Not sure what you need? Ask and we will talk it through.")]),
                        faq("Common questions", &[("How do I get a quote?", "Send us a message on the contact page with what you need. We reply with a price before any work starts."), ("Which areas do you cover?", "Tell us where you are when you get in touch and we will let you know."), ("When can you start?", "We suggest the earliest time that suits you when we reply.")]),
                        cta("Need a hand?", "Tell us about the job and we will send a quote.", quote),
                        footer(b, &nav),
                    ]),
                ),
                start(
                    "Contact",
                    "/contact",
                    page(vec![header(b, &nav, quote), form_hero("Contact", "Get a quote", &b.contact_line("Send us a message about the job and we will reply with a quote."), form_id), footer(b, &nav)]),
                ),
            ]
        }
    }
}

pub fn template(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.id == id)
}

pub fn start_files(type_: &str, name: &str, project_id: &str, tokens: &JsonObject, from: Option<&Template>, notes: &[String], pages: Option<Vec<StartPage>>) -> Files {
    let start = match (pages, from) {
        (Some(pages), _) => pages,
        (None, Some(from)) => template_pages(from.id, &Business { name: name.to_owned(), ..Business::default() }, None),
        (None, None) => blank(type_, name, project_id),
    };
    let entries: Vec<(String, StartPage)> = start.into_iter().map(|page| (new_id(), page)).collect();
    let mut site = empty_site();
    site["pages"] = Value::Array(entries.iter().map(|(id, page)| json!({ "id": id, "name": page.name, "path": page.path })).collect());
    site["seo"] = json!({ "title": name });
    site["notes"] = json!(notes);
    let mut styles = JsonObject::new();
    for token in keys(tokens) {
        if TOKEN_NAME.is_match(&token) {
            styles.insert(token.clone(), tokens[&token].clone());
        }
    }
    let mut files = Files::new();
    files.insert(STYLE_FILE.into(), Value::String(write_json(&json!({ "tokens": styles, "css": "", "fonts": [] }))));
    files.insert(SITE_FILE.into(), Value::String(write_json(&site)));
    for (id, page) in entries {
        files.insert(page_path(&id), Value::String(write_json(&page.file)));
    }
    files
}
