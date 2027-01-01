// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_schema as z;
use madops_base_shared::email_layout::{EmailBlock, FileTile};
use madops_base_shared::js::trim;
use madops_base_shared::wall_clock::{Clock, offset_at, time_in_words};
use madops_base_shared::words::{long_date, words};
use serde_json::{Value, json};

use crate::bearer::hide_secrets;

pub const IN_SUBJECT: usize = 80;
pub const IN_QUOTE: usize = 160;
pub const IN_MESSAGE: usize = 2_000;

pub fn cut(text: &str, most: usize) -> String {
    let text = trim(text);
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most).collect();
    let end = kept.rfind(char::is_whitespace).filter(|at| *at > kept.len() / 2).unwrap_or(kept.len());
    format!("{}…", kept[..end].trim_end())
}

pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn size_said(bytes: f64) -> String {
    if bytes >= 1_048_576.0 { format!("{:.1} MB", bytes / 1_048_576.0) } else { format!("{} KB", (bytes / 1024.0).ceil().max(1.0)) }
}

#[derive(Clone, Debug)]
pub struct MailReader {
    pub language: String,
    pub zone: String,
    pub clock: Clock,
    pub now: i64,
}

impl MailReader {
    pub fn of(input: &Value, now: i64) -> Self {
        let field = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        Self { language: field("language"), zone: field("timeZone"), clock: if input["clock"] == "24h" { Clock::H24 } else { Clock::H12 }, now }
    }

    pub fn notice(&self, key: &str, values: &[(&str, &str)]) -> String {
        words(&self.language, &format!("server.notice.{key}"), values)
    }

    pub fn at(&self, at: i64) -> String {
        if self.now - at < 12 * 3_600_000 { time_in_words(at, &self.zone, self.clock) } else { long_date(&self.language, at + offset_at(at, &self.zone)) }
    }

    pub fn subject(&self, about: &str, told: &str) -> String {
        let told = one_line(told);
        if told.is_empty() { about.to_owned() } else { self.notice("with", &[("about", about), ("text", &cut(&told, IN_SUBJECT))]) }
    }

    pub fn teammate(&self, name: &str, source: String, at: i64) -> EmailBlock {
        EmailBlock::Sender { name: name.to_owned(), at: self.at(at), source, picture: None, mark: None }
    }

    pub fn file(&self, content_type: &str, name: &str, bytes: f64) -> EmailBlock {
        let own = |key: &str| words(&self.language, &format!("server.message.{key}"), &[]);
        let (tile, label) = match content_type.split('/').next() {
            Some("audio") => (FileTile::Play, own("voice")),
            Some("video") => (FileTile::Play, own("video")),
            Some("image") => (FileTile::Word("IMG".to_owned()), own("photo")),
            _ => {
                let ending = name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| (1..=4).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric()));
                (FileTile::Word(ending.unwrap_or_else(|| "•••".to_owned())), if name.is_empty() { own("file") } else { cut(name, 80) })
            }
        };
        EmailBlock::File { tile, label, detail: size_said(bytes), url: None }
    }

    pub fn open(&self, kind: &str) -> String {
        let key = match kind {
            "contact" => "openContact",
            "opportunity" => "openOpportunity",
            "task" => "openTask",
            "project" => "openProject",
            "company" => "openCompany",
            "booking" => "openAppointment",
            "ticket" => "openTicket",
            _ => "openIt",
        };
        self.notice(key, &[])
    }
}

pub fn written(text: &str) -> String {
    cut(&hide_secrets(text), IN_MESSAGE)
}

pub async fn user_name(db: &Db, account_id: &str, id: &str) -> Result<Option<String>, Error> {
    let found = db.query("SELECT name FROM users WHERE account_id = $1 AND id::text = $2", &[Param::from(account_id), Param::from(id)]).await?;
    Ok(found.first().and_then(|row| row.str("name")).filter(|name| !trim(name).is_empty()))
}

pub fn unseen(input: &Value) -> Value {
    json!({ "seen": false, "title": input["title"], "lead": "", "blocks": [], "page": null, "action": null })
}

pub fn told(title: &str, lead: &str, blocks: &[EmailBlock], page: Option<String>, action: &str) -> Result<Value, Error> {
    Ok(json!({ "seen": true, "title": title, "lead": cut(&one_line(lead), IN_QUOTE), "blocks": serde_json::to_value(blocks)?, "page": page, "action": action }))
}

pub fn mail_input(more: Vec<(&'static str, z::Schema)>) -> z::Schema {
    let id = z::uuid;
    let mut fields = vec![
        ("userId", id()),
        ("id", id()),
        ("title", z::string()),
        ("timeZone", z::string().min(1).max(100)),
        ("clock", z::enumeration(&["12h", "24h"])),
        ("language", z::string().max(20)),
        ("by", id().optional()),
    ];
    fields.extend(more);
    z::object(fields)
}

pub fn mail_output() -> z::Schema {
    z::object([
        ("seen", z::boolean()),
        ("title", z::string()),
        ("lead", z::string()),
        ("blocks", z::array(z::unknown())),
        ("page", z::string().nullable()),
        ("action", z::string().nullable()),
    ])
}
