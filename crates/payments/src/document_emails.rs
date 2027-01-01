// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::email_layout::{EmailBlock, email_action_html, email_blocks_html, email_blocks_text};
use madops_base::shared::js::{iso_date, trim};
use madops_base::shared::words::{long_day, words};

#[derive(Clone, Debug)]
pub struct DocumentLook {
    pub business: String,
    pub country: Option<String>,
    pub language: &'static str,
}

impl DocumentLook {
    fn say(&self, key: &str, title: &str, link: &str) -> String {
        words(self.language, &format!("server.document.{key}"), &[("business", &self.business), ("title", title), ("link", link)])
    }

    fn or_nameless(&self, key: &str) -> String {
        format!("{key}{}", if self.business.is_empty() { "NoBusiness" } else { "" })
    }
}

#[derive(Clone, Debug)]
pub struct DocumentMessage {
    pub subject: String,
    pub sms: String,
    pub text: String,
    pub html: String,
    pub action: Option<(String, String)>,
}

pub fn document_look(business: String, country: Option<String>, language: &'static str) -> DocumentLook {
    DocumentLook { business, country, language }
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

fn render(look: &DocumentLook, layout: Layout) -> DocumentMessage {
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
    let mut html = vec![email_blocks_html(look.language, &words)];
    if let Some((label, url)) = &layout.button {
        html.push(email_action_html(label, url));
    }
    if !after.is_empty() {
        html.push(email_blocks_html(look.language, &after));
    }
    DocumentMessage { subject: layout.subject, sms: layout.sms, text: email_blocks_text(look.language, &all), html: html.join("\n"), action: layout.button }
}

pub struct LinkDoc<'a> {
    pub title: &'a str,
    pub role: &'a str,
    pub url: &'a str,
    pub last_day_ms: Option<i64>,
    pub message: Option<&'a str>,
}

pub fn link_message(look: &DocumentLook, kind: &str, doc: &LinkDoc<'_>) -> DocumentMessage {
    let act = match doc.role {
        "signer" => "sign",
        "approver" => "approve",
        _ => "view",
    };
    let about = match kind {
        "turn" if act != "view" => "Turn",
        "reminder" if act != "view" => "Reminder",
        _ => "",
    };
    let say = |key: &str| look.say(key, doc.title, doc.url);
    let subject = format!("{act}{about}Subject");
    let message = if about.is_empty() { doc.message.map(trim).filter(|m| !m.is_empty()) } else { None };
    render(
        look,
        Layout {
            subject: say(&if about.is_empty() { look.or_nameless(&subject) } else { subject }),
            sms: say(&look.or_nameless(&format!("{act}{about}Sms"))),
            lead: None,
            note: doc.last_day_ms.map(|ms| (say(if act == "view" { "viewUntil" } else if act == "sign" { "signBy" } else { "approveBy" }), long_day(look.language, &iso_date(ms), look.country.as_deref()))),
            quote: message.map(|m| (say(&look.or_nameless("message")), m.to_owned())),
            button: Some((say(&format!("{act}Action")), doc.url.to_owned())),
            footnote: Some(say(&format!("{act}Note"))),
        },
    )
}

pub fn withdrawn_message(look: &DocumentLook, title: &str, reason: Option<&str>) -> DocumentMessage {
    let say = |key: &str| look.say(key, title, "");
    let sms = say(&look.or_nameless("withdrawn"));
    let reason = reason.map(trim).filter(|r| !r.is_empty());
    render(
        look,
        Layout {
            subject: say(&look.or_nameless("withdrawnSubject")),
            lead: reason.is_none().then(|| sms.clone()),
            sms,
            note: None,
            quote: reason.map(|r| (say("withdrawnReason"), r.to_owned())),
            button: None,
            footnote: None,
        },
    )
}

pub fn completed_message(look: &DocumentLook, title: &str, url: &str, completed_on: &str) -> DocumentMessage {
    let say = |key: &str| look.say(key, title, url);
    render(
        look,
        Layout {
            subject: say("completedSubject"),
            sms: say(&look.or_nameless("completedSms")),
            lead: None,
            note: Some((say("completedOn"), long_day(look.language, completed_on, look.country.as_deref()))),
            quote: None,
            button: Some((say("completedAction"), url.to_owned())),
            footnote: Some(say("completedNote")),
        },
    )
}
