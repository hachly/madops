// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::shared::words::words;
use serde_json::{Map, Value, json};

use crate::business_name::BUSINESS;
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
            start("Registration", "/", page(webinar(name, json!({ "type": "webinar-register", "props": { "next": "/confirmed" } })))),
            start("Confirmation", "/confirmed", page(vec![with_child(block("hero", json!({ "headline": "You are registered", "layout": "centered" })), json!({ "type": "webinar-confirmation", "props": {} }))])),
            start("Watch", "/watch", page(vec![section(vec![heading(name, 1), json!({ "type": "webinar-watch", "props": {} })], None)])),
        ],
        "form" | "survey" | "quiz" => vec![start(name, "/", page(vec![section(vec![json!({ "type": "form", "props": { "formId": project_id } })], None)]))],
        "blog" => vec![start("Blog", "/", page(vec![section(vec![heading(name, 1), json!({ "type": "posts", "props": { "limit": 10 } })], Some("hero"))]))],
        "store" => store_pages(name, None),
        _ => vec![start("Home", "/", page(vec![section(vec![heading(name, 1), text("Welcome.")], Some("hero"))]))],
    }
}

pub fn store_pages(name: &str, form_id: Option<&str>) -> Vec<StartPage> {
    let nav: &[(&str, &str)] = if form_id.is_some() { &[("Shop", "/"), ("Contact", "/contact")] } else { &[("Shop", "/")] };
    let grid = section(vec![heading(name, 1), json!({ "type": "products", "props": { "limit": 24 } })], Some("products"));
    let mut pages = vec![start("Shop", "/", page(vec![header(nav, ("", "")), grid, footer(nav)]))];
    if form_id.is_some() {
        let ask = contact_line("Send us a message about an order, a delivery or a return.");
        pages.push(start("Contact", "/contact", page(vec![header(nav, ("", "")), form_hero("Contact", "Get in touch", &ask, form_id), footer(nav)])));
    }
    pages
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

pub const TEMPLATES: [Template; 5] = [
    Template { id: "lead-magnet-funnel", name: "Lead magnet funnel", type_: "funnel", description: "An opt-in page with a sign-up form and a thank-you page.", form: Some(TemplateForm::SignUp) },
    Template { id: "sales-funnel", name: "Sales funnel", type_: "funnel", description: "An opt-in page with a sign-up form, a sales page with your price and a thank-you page.", form: Some(TemplateForm::SignUp) },
    Template { id: "local-business", name: "Local service", type_: "website", description: "Home, services and a contact page with a quote form, for a trade or local service.", form: Some(TemplateForm::Contact) },
    Template { id: "professional-services", name: "Consultant or advisor", type_: "website", description: "Home, about and a contact page with a booking request form, for a consultant, coach or advisor.", form: Some(TemplateForm::Contact) },
    Template { id: "cafe", name: "Café or restaurant", type_: "website", description: "Home, menu and a visit page with your address and a contact form, for a café, bakery or restaurant.", form: Some(TemplateForm::Contact) },
];

fn contact_line(ask: &str) -> String {
    format!("Call {{{{business.phone}}}}. Email {{{{business.email}}}}. Visit us at {{{{business.address}}}}. {ask}")
}

fn block(kind: &str, props: Value) -> Value {
    json!({ "type": kind, "props": props })
}

fn links(items: &[(&str, &str)]) -> Value {
    Value::Array(items.iter().map(|(label, href)| json!({ "label": label, "href": href })).collect())
}

fn header(nav: &[(&str, &str)], action: (&str, &str)) -> Value {
    block("header", json!({ "name": BUSINESS, "links": links(nav), "buttonText": action.0, "buttonHref": action.1 }))
}

fn footer(nav: &[(&str, &str)]) -> Value {
    block("footer", json!({ "name": BUSINESS, "text": "{{business.phone}} · {{business.email}} · {{business.address}}", "links": links(nav) }))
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
    block("hero", json!({ "eyebrow": eyebrow, "headline": headline, "subheadline": subheadline, "layout": "centered", "tone": "tint", "buttonText": first.0, "buttonHref": first.1, "secondaryText": second.0, "secondaryHref": second.1 }))
}

fn with_child(mut node: Value, child: Value) -> Value {
    if !child.is_null() {
        node["children"] = json!([child]);
    }
    node
}

fn form_node(id: &str) -> Value {
    json!({ "type": "form", "props": { "formId": id } })
}

fn form_hero(eyebrow: &str, headline: &str, subheadline: &str, form_id: Option<&str>) -> Value {
    with_child(block("hero", json!({ "id": "start", "eyebrow": eyebrow, "headline": headline, "subheadline": subheadline, "layout": "split", "tone": "tint" })), form_id.map_or(Value::Null, form_node))
}

fn picture_row(title: &str, text: &str, bullets: &[&str], side: &str) -> Value {
    let bullets: Vec<Value> = bullets.iter().map(|text| json!({ "text": text })).collect();
    block("feature-row", json!({ "title": title, "text": text, "bullets": bullets, "side": side, "image": "", "imageAlt": "" }))
}

pub fn sample(kind: &str, now_ms: i64) -> Option<Value> {
    Some(match kind {
        "hero" => block("hero", json!({ "headline": "Say what changes for them, in one line", "subheadline": "Then who it is for and how it works, in a sentence or two.", "buttonText": "Get started", "buttonHref": "#next", "tone": "tint", "image": "", "imageAlt": "" })),
        "features" => cards("What you get", "3", &[("check", "The first thing they get", "Say in one sentence what it does for them."), ("star", "The second thing they get", "Talk about their result, not about how it is made."), ("heart", "The third thing they get", "Three is enough. Add a fourth only if it matters.")]),
        "feature-row" => picture_row("One thing worth showing", "Make one point in a few lines, and put a picture next to it that shows the real thing.", &["Something they should know", "Something that sets you apart"], "right"),
        "video" => with_child(block("cta", json!({ "title": "See how it works", "text": "Say in one line what they will see.", "tone": "light" })), json!({ "type": "video", "props": { "src": "", "title": "" } })),
        "countdown" => with_child(
            block("cta", json!({ "title": "This offer ends soon", "text": "Say what they get if they decide before then.", "buttonText": "Get it now", "buttonHref": "#next" })),
            json!({ "type": "countdown", "props": { "until": iso_ms((now_ms / HOUR_MS + 7 * 24) * HOUR_MS), "message": "This offer has ended." } }),
        ),
        "testimonials" => {
            let quotes = ["Paste what a client told you, in their own words.", "Two or three sentences about the result they got are plenty.", "Ask a recent client for a line: most people are glad to help."];
            let items: Vec<Value> = quotes.into_iter().map(|quote| json!({ "quote": quote, "name": "Client name", "role": "What they do", "avatar": "" })).collect();
            block("testimonials", json!({ "title": "What clients say", "items": items }))
        }
        "pricing" => block(
            "pricing",
            json!({ "title": "Everything in one price", "plans": [{
                "name": "Your offer", "price": "Your price", "period": "one payment", "description": "Say in one line who it is for.",
                "features": "The main thing they get\nThe second thing they get\nHow long they can use it\nHow they reach you for help", "buttonText": "Buy now", "buttonHref": "#next",
            }] }),
        ),
        "faq" => faq("Questions people ask", &[("Who is this for?", "Describe the person you had in mind when you made it."), ("What happens after I sign up?", "Say what they get straight away and what comes next."), ("How much time does it take?", "Say how much time to set aside, and for how long."), ("What if it is not right for me?", "Say plainly what they can do then.")]),
        "logos" => {
            let items: Vec<Value> = ["First client", "Second client", "Third client", "Fourth client"].into_iter().map(|name| json!({ "name": name, "src": "" })).collect();
            block("logos", json!({ "title": "People we have worked with", "items": items }))
        }
        "steps" => steps("How it works", &[("Start here", "The first thing they do, and how long it takes."), ("Then this", "What happens next, in plain words."), ("And you are done", "What they have at the end.")], ("", "")),
        "guarantee" => block("guarantee", json!({ "badge": "Our promise", "title": "If it is not right for you", "text": "Say what you will do about it, and how long they have to tell you." })),
        "cta" => cta("Ready to start?", "Say what happens when they click.", ("Get started", "#next")),
        _ => return None,
    })
}

const HOUR_MS: i64 = 3_600_000;

fn opt_in(form_id: Option<&str>) -> Vec<Value> {
    vec![
        form_hero("Free guide", "Get the free guide", &format!("Leave your name and email and {BUSINESS} will send it straight away. You can unsubscribe at any time."), form_id),
        cards("What is inside", "3", &[("pin", "Where to start", "The first step to take, so you are not left guessing."), ("bolt", "What to skip", "The things that take up time and change nothing."), ("check", "What to do next", "A short list you can work through this week.")]),
        picture_row(&format!("From {BUSINESS}"), "This is what we tell the people we work with first, written down so you can use it in your own time.", &["Plain words, no jargon", "Yours to keep"], "left"),
        cta("Ready when you are", "Leave your email and the guide is on its way.", ("Get the guide", "#start")),
    ]
}

fn sales(now_ms: i64) -> Vec<Value> {
    let part = |kind: &str| sample(kind, now_ms).unwrap_or(Value::Null);
    let mut top = part("hero");
    top["props"]["buttonText"] = json!("See the price");
    top["props"]["buttonHref"] = json!("#price");
    let mut price = part("pricing");
    price["props"]["id"] = json!("price");
    vec![
        top,
        part("features"),
        picture_row("Is this for you?", "It is made for people who want to get this done properly, without working it all out alone.", &["You have tried on your own and got stuck", "You want clear steps, not more theory", "You can give it a little time every week"], "left"),
        steps("How it works", &[("Join today", "You get everything straight after you pay."), ("Take it step by step", "One thing at a time, at your own pace."), ("Ask when you are stuck", "We answer and help you move on.")], ("", "")),
        part("testimonials"),
        price,
        part("guarantee"),
        part("faq"),
        cta("Ready to start?", "You can begin today.", ("See the price", "#price")),
    ]
}

fn webinar(headline: &str, sign_up: Value) -> Vec<Value> {
    vec![
        with_child(block("hero", json!({ "id": "start", "eyebrow": "Free online session", "headline": headline, "subheadline": format!("Save your seat and {BUSINESS} will email you your own link to join."), "layout": "split", "tone": "tint" })), sign_up),
        cards("What we will cover", "3", &[("chart", "Where most people get stuck", "And the change that gets them moving again."), ("bolt", "How it is done", "You see every step, from start to finish."), ("chat", "Your questions", "Bring them along: we answer them at the end.")]),
        picture_row("Your host", "Say who you are and why you know this. Two or three sentences are enough.", &[], "left"),
        faq("Good to know", &[("Is it really free?", "Yes. All you need to do is save your seat."), ("What do I need?", "A phone or a computer with sound."), ("Do I have to be on camera?", "No. You can watch, listen and ask questions in writing.")]),
        cta("Save your seat", "It takes less than a minute.", ("Save my seat", "#start")),
    ]
}

fn thank_you() -> Vec<Value> {
    vec![
        hero("You are in", "Thank you: check your inbox", "What you asked for is on its way. If it has not arrived in a few minutes, look in your spam folder.", ("Back to the start", "/"), ("", "")),
        steps("What happens next", &[("Open the email", &format!("It comes from {BUSINESS}.")), ("Take a look through", "Start with the part you need most."), ("Write back to us", "Reply to the email with any question.")], ("", "")),
    ]
}

pub const PAGE_KINDS: [&str; 5] = ["opt-in", "sales", "webinar", "thank-you", "blank"];

pub fn sign_up_form(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "opt-in" => Some(("Free guide", "Send me the guide")),
        "webinar" => Some(("Webinar sign-up", "Save my seat")),
        _ => None,
    }
}

pub fn page_of_kind(kind: &str, project_type: &str, form_id: Option<&str>, now_ms: i64) -> Value {
    page(match kind {
        "opt-in" => opt_in(form_id),
        "sales" => sales(now_ms),
        "webinar" => {
            let sign_up = if project_type == "webinar" { json!({ "type": "webinar-register", "props": { "next": "/confirmed" } }) } else { form_id.map_or(Value::Null, form_node) };
            webinar("Say what they will be able to do after this session", sign_up)
        }
        "thank-you" => thank_you(),
        _ => vec![],
    })
}

pub fn person_fields(language: &str) -> Vec<Value> {
    vec![
        json!({ "key": "name", "label": words(language, "server.form.yourName", &[]), "type": "text", "mapTo": "contact.name", "required": true }),
        json!({ "key": "email", "label": words(language, "server.chat.email", &[]), "type": "email", "mapTo": "contact.email", "required": true }),
    ]
}

pub fn template_pages(id: &str, form_id: Option<&str>, now_ms: i64) -> Vec<StartPage> {
    let name = BUSINESS;
    match id {
        "lead-magnet-funnel" => vec![start("Opt-in", "/", page(opt_in(form_id))), start("Thank you", "/thank-you", page(thank_you()))],
        "sales-funnel" => vec![start("Opt-in", "/", page(opt_in(form_id))), start("Sales page", "/offer", page(sales(now_ms))), start("Thank you", "/thank-you", page(thank_you()))],
        "professional-services" => {
            let nav = [("About", "/about"), ("Contact", "/contact")];
            let book = ("Book a call", "/contact");
            vec![
                start(
                    "Home",
                    "/",
                    page(vec![
                        header(&nav, book),
                        hero("", &format!("Clear, practical advice from {name}"), "Help for owners who want to make good decisions and get on with running their business.", book, ("About us", "/about")),
                        cards("How we help", "3", &[("chart", "See where you stand", "We look at how things run today and what is holding you back."), ("sparkle", "Make a plan", "You get a short plan with clear priorities, in plain words."), ("rocket", "Put it into practice", "We help you act on it and check in as things change.")]),
                        steps("Working together", &[("A first conversation", "Tell us what you want to change. No cost and no obligation."), ("A clear proposal", "You see the scope and fee before anything starts."), ("Regular check-ins", "We keep you up to date and adjust as we go.")], book),
                        cta("Let us talk about what you need", "Book a call and we will find a time that suits you.", book),
                        footer(&nav),
                    ]),
                ),
                start(
                    "About",
                    "/about",
                    page(vec![
                        header(&nav, book),
                        hero("", &format!("About {name}"), "Who we are, how we work and what we care about.", book, ("", "")),
                        cards("How we work", "2", &[("chat", "Plain words", "No jargon: you always know what we recommend and why."), ("users", "Your goals first", "We start from what you want to achieve, not from a standard package."), ("shield", "Honest advice", "If we are not the right fit for you, we will say so."), ("money", "Clear costs", "You agree the scope and fee before any work starts.")]),
                        cta("Ready to talk?", "Book a call and tell us where you want to get to.", book),
                        footer(&nav),
                    ]),
                ),
                start(
                    "Contact",
                    "/contact",
                    page(vec![header(&nav, book), form_hero("Contact", "Book a call", &contact_line("Send us a message with a little about what you need and we will suggest a time."), form_id), footer(&nav)]),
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
                        header(&nav, visit),
                        hero("", &format!("Good food and a warm welcome at {name}"), "Drop in for breakfast, lunch or a coffee with friends.", ("See the menu", "/menu"), visit),
                        cards("What to expect", "3", &[("leaf", "Made in our kitchen", "Food we cook and bake ourselves, with seasonal ingredients."), ("heart", "A friendly welcome", "Come as you are: everyone is welcome."), ("home", "Room to stay a while", "Comfortable seats, good coffee and no rush.")]),
                        cta("Come and see us", "Find our opening times and how to get here.", visit),
                        footer(&nav),
                    ]),
                ),
                start(
                    "Menu",
                    "/menu",
                    page(vec![
                        header(&nav, visit),
                        hero("", "Our menu", "A taste of what we serve. Ask about today's specials when you visit.", visit, ("", "")),
                        cards("", "3", &[("clock", "Breakfast", "Eggs, toast, pastries and porridge, served all morning."), ("leaf", "Lunch", "Soups, salads and sandwiches made fresh each day."), ("heart", "Drinks and treats", "Coffee, tea, cold drinks and something sweet.")]),
                        cta("Hungry yet?", "We would love to see you.", visit),
                        footer(&nav),
                    ]),
                ),
                start(
                    "Visit us",
                    "/visit",
                    page(vec![header(&nav, ("See the menu", "/menu")), form_hero("Visit us", "Visit or get in touch", &format!("We are open {{{{business.hours}}}}. {}", contact_line("Send us a message about bookings for groups, allergies or anything else.")), form_id), footer(&nav)]),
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
                        header(&nav, quote),
                        hero("", &format!("Friendly, reliable help from {name}"), "Tell us what you need and we will come back with a clear quote. No pressure and no jargon.", quote, ("See our services", "/services")),
                        cards("Why people choose us", "3", &[("chat", "Straight answers", "We explain what needs doing and what it costs before we start."), ("shield", "Done properly", "Careful work, and we leave the place tidy."), ("calendar", "Times that suit you", "Pick a time that fits around your day.")]),
                        steps("How it works", &[("Tell us what you need", "Send a short message or give us a call."), ("Get a clear quote", "We reply with what we would do and the price."), ("We get it done", "At a time that suits you.")], quote),
                        cta("Ready when you are", "Send us a message and we will get back to you with a quote.", quote),
                        footer(&nav),
                    ]),
                ),
                start(
                    "Services",
                    "/services",
                    page(vec![
                        header(&nav, quote),
                        hero("", "Our services", "What we do, how it works and what to expect.", quote, ("", "")),
                        cards("", "2", &[("bolt", "Repairs", "Fixing what is broken, quickly and properly."), ("home", "Installations", "New fittings put in safely and neatly."), ("check", "Regular maintenance", "Checks and servicing that stop small problems growing."), ("chat", "Advice", "Not sure what you need? Ask and we will talk it through.")]),
                        faq("Common questions", &[("How do I get a quote?", "Send us a message on the contact page with what you need. We reply with a price before any work starts."), ("Which areas do you cover?", "Tell us where you are when you get in touch and we will let you know."), ("When can you start?", "We suggest the earliest time that suits you when we reply.")]),
                        cta("Need a hand?", "Tell us about the job and we will send a quote.", quote),
                        footer(&nav),
                    ]),
                ),
                start(
                    "Contact",
                    "/contact",
                    page(vec![header(&nav, quote), form_hero("Contact", "Get a quote", &contact_line("Send us a message about the job and we will reply with a quote."), form_id), footer(&nav)]),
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
        (None, Some(from)) => template_pages(from.id, None, 0),
        (None, None) => blank(type_, name, project_id),
    };
    let entries: Vec<(String, StartPage)> = start.into_iter().map(|page| (new_id(), page)).collect();
    let mut site = empty_site();
    site["pages"] = Value::Array(entries.iter().map(|(id, page)| json!({ "id": id, "name": page.name, "path": page.path })).collect());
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
