// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::email_layout::{EmailBlock, email_action_html, email_blocks_html, email_blocks_text};
use madops_base::shared::js::trim;

#[derive(Clone, Debug)]
pub struct DocumentLook {
    pub business: String,
}

#[derive(Clone, Debug)]
pub struct DocumentMessage {
    pub subject: String,
    pub sms: String,
    pub text: String,
    pub html: String,
    pub action: Option<(String, String)>,
}

pub fn document_look(business: &str) -> DocumentLook {
    DocumentLook { business: business.to_owned() }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn long_day_of_ms(ms: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(ms) else { return String::new() };
    let date = at.date_naive();
    format!("{} {} {}", chrono::Datelike::day(&date), MONTHS[chrono::Datelike::month0(&date) as usize], chrono::Datelike::year(&date))
}

pub fn long_day(value: &str) -> String {
    let day: String = value.chars().take(10).collect();
    madops_base::js::date_parse(&format!("{day}T00:00:00Z")).map_or_else(String::new, long_day_of_ms)
}

struct Layout {
    subject: String,
    sms: String,
    lead: Option<String>,
    note: Option<(String, String)>,
    quote: Option<(String, String)>,
    button: Option<(String, String)>,
    footnote: Option<String>,
}

fn render(_look: &DocumentLook, layout: Layout) -> DocumentMessage {
    let mut words: Vec<EmailBlock> = layout.lead.iter().map(|lead| EmailBlock::Text { text: lead.clone() }).collect();
    words.extend(layout.note.iter().map(|note| EmailBlock::Rows { rows: vec![note.clone()] }));
    if let Some((label, text)) = &layout.quote {
        words.push(EmailBlock::Quote { text: text.clone(), label: Some(label.clone()) });
    }
    let after: Vec<EmailBlock> = layout.footnote.iter().map(|text| EmailBlock::Note { text: text.clone() }).collect();
    let mut all = words.clone();
    if let Some((label, url)) = &layout.button {
        all.push(EmailBlock::Button { label: label.clone(), url: url.clone() });
    }
    all.extend(after.clone());
    let mut html = vec![email_blocks_html(&words)];
    if let Some((label, url)) = &layout.button {
        html.push(email_action_html(label, url));
    }
    if !after.is_empty() {
        html.push(email_blocks_html(&after));
    }
    DocumentMessage { subject: layout.subject, sms: layout.sms, text: email_blocks_text(&all), html: html.join("\n"), action: layout.button }
}

fn verb(role: &str) -> &'static str {
    match role {
        "signer" => "sign",
        "approver" => "approve",
        _ => "review",
    }
}

fn noun(role: &str) -> &'static str {
    match role {
        "signer" => "signature",
        "approver" => "approval",
        _ => "review",
    }
}

fn button(role: &str) -> &'static str {
    match role {
        "signer" => "Review and sign",
        "approver" => "Review and approve",
        _ => "View document",
    }
}

fn by(role: &str) -> &'static str {
    match role {
        "signer" => "Sign by",
        "approver" => "Approve by",
        _ => "Open until",
    }
}

fn keep_link(role: &str) -> String {
    if role == "viewer" { "Do not forward this email: its link is just for you.".to_owned() } else { format!("Do not forward this email: anyone with its link can {} as you.", verb(role)) }
}

fn sms_line(business: &str, words: &str, url: &str) -> String {
    if business.is_empty() {
        let units: Vec<u16> = words.encode_utf16().collect();
        let first = String::from_utf16_lossy(&units[..units.len().min(1)]).to_uppercase();
        format!("{first}{}: {url}", String::from_utf16_lossy(&units[units.len().min(1)..]))
    } else {
        format!("{business}: {words}: {url}")
    }
}

pub struct LinkDoc<'a> {
    pub title: &'a str,
    pub role: &'a str,
    pub url: &'a str,
    pub last_day_ms: Option<i64>,
    pub message: Option<&'a str>,
}

pub fn link_message(look: &DocumentLook, kind: &str, doc: &LinkDoc<'_>) -> DocumentMessage {
    let (title, role, url) = (doc.title, doc.role, doc.url);
    let from = look.business.as_str();
    let who = if from.is_empty() { "The sender" } else { from };
    let verb = verb(role);
    let as_ = if role == "viewer" { "request" } else { kind };
    let (subject, sms) = if as_ == "turn" {
        (format!("Your turn to {verb} {title}"), format!("it's your turn to {verb} {title}"))
    } else if as_ == "reminder" {
        (format!("Reminder: {title} is waiting for your {}", noun(role)), format!("a reminder to {verb} {title}"))
    } else if role == "viewer" {
        (if from.is_empty() { format!("{title} was shared with you") } else { format!("{from} shared {title} with you") }, format!("please review {title}"))
    } else {
        (if from.is_empty() { format!("Please {verb} {title}") } else { format!("{from} sent you {title} to {verb}") }, format!("please {verb} {title}"))
    };
    let message = if as_ == "request" { doc.message.map(trim).filter(|m| !m.is_empty()) } else { None };
    render(
        look,
        Layout {
            subject,
            sms: sms_line(from, &sms, url),
            lead: None,
            note: doc.last_day_ms.map(|ms| (by(role).to_owned(), long_day_of_ms(ms))),
            quote: message.map(|m| (format!("Message from {who}"), m.to_owned())),
            button: Some((button(role).to_owned(), url.to_owned())),
            footnote: Some(keep_link(role)),
        },
    )
}

pub fn withdrawn_message(look: &DocumentLook, title: &str, reason: Option<&str>) -> DocumentMessage {
    let from = look.business.as_str();
    let who = if from.is_empty() { "The sender" } else { from };
    let sms = format!("{who} withdrew {title}.");
    let reason = reason.map(trim).filter(|r| !r.is_empty());
    render(
        look,
        Layout {
            subject: if from.is_empty() { format!("Withdrawn: {title}") } else { format!("{from} withdrew {title}") },
            lead: reason.is_none().then(|| sms.clone()),
            sms,
            note: None,
            quote: reason.map(|r| ("Reason given".to_owned(), r.to_owned())),
            button: None,
            footnote: None,
        },
    )
}

pub fn completed_message(look: &DocumentLook, title: &str, url: &str, completed_on_ms: i64) -> DocumentMessage {
    let from = look.business.as_str();
    render(
        look,
        Layout {
            subject: format!("Everyone has signed {title}"),
            sms: sms_line(from, &format!("everyone has signed {title}"), url),
            lead: None,
            note: Some(("Completed on".to_owned(), long_day_of_ms(completed_on_ms))),
            quote: None,
            button: Some(("Download signed copy".to_owned(), url.to_owned())),
            footnote: Some("Keep this email to open your signed copy later. Do not forward it.".to_owned()),
        },
    )
}
