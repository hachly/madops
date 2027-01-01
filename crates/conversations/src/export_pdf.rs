// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use base64::Engine;
use chrono::{DateTime, Datelike, Timelike, Utc};
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::error::{Error, ToolError};
use madops_base::json::iso_ms;
use madops_base::js::date_parse;
use madops_base::record::{RecordInfo, db_of, find_records, invalid, place_of, spoken_names};
use madops_base::seams::Seams;
use madops_base::seams::pages::{RenderError, TranscriptDay, TranscriptEntry, TranscriptJob, TranscriptOptions, TranscriptQuote, TranscriptSection, printable, render_transcript};
use madops_base::shared::HIDDEN_ADDRESS;
use madops_base::shared::js::{slice, to_lower, trim};
use madops_base::shared::wall_clock::{is_time_zone, offset_at};
use madops_base::tenant::PrincipalKind;
use regex::Regex;
use serde_json::{Value, json};

use crate::calls::call_tool;
use madops_base::js::truthy_at as truthy;
use madops_base::json::str_of as text_of;
use madops_base::json::strings_of;

const MISSING: &str = "\u{fffd}";

pub const EXPORT_MAX_PAGES: u32 = 2000;

pub fn channel_word(channel: &str) -> Option<&'static str> {
    Some(match channel {
        "sms" => "SMS",
        "mms" => "MMS",
        "email" => "Email",
        "call" => "Call",
        "whatsapp" => "WhatsApp",
        "facebook" => "Facebook",
        "instagram" => "Instagram",
        "telegram" => "Telegram",
        "tiktok" => "TikTok",
        "live-chat" => "Live chat",
        "social-comment" => "Comment",
        "feedback" => "Feedback",
        _ => return None,
    })
}

fn not_gone(status: &str) -> Option<&'static str> {
    Some(match status {
        "failed" => "Failed",
        "blocked" => "Not sent",
        "undelivered" => "Not delivered",
        "cancelled" => "Cancelled",
        "complained" => "Marked as spam by the recipient",
        _ => return None,
    })
}

const ACTIVITY: [(&str, &str); 8] = [
    ("appointment", "Appointment"),
    ("payment", "Payment"),
    ("document", "Document"),
    ("task", "Task"),
    ("note", "Note"),
    ("review", "Review"),
    ("review-request", "Review request"),
    ("form", "Form"),
];
const ACTIVITY_MAX: usize = 2000;

struct Activity {
    kind: String,
    at: String,
    summary: String,
}

async fn read_data(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    let result = call_tool(ctx, tool, input, None).await?;
    Ok(result.data().cloned())
}

async fn name_alone(ctx: &Ctx, contact_id: &str) -> Result<Option<String>, Error> {
    let place = place_of(&ctx.tenant)?;
    let found: Vec<RecordInfo> = find_records(db_of(ctx)?, &place, &[contact_id.to_owned()], false).await?.into_values().collect();
    Ok(spoken_names(ctx, &place, &found).await?.remove(contact_id))
}

async fn activity_of(ctx: &Ctx, contact_id: &str, start: Option<i64>, end: Option<i64>) -> Result<Vec<Activity>, Error> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut ask = json!({ "recordId": contact_id, "types": ACTIVITY.iter().map(|(k, _)| *k).collect::<Vec<_>>(), "limit": 100 });
        if let Some(c) = &cursor {
            ask["cursor"] = json!(c);
        }
        let Some(page) = read_data(ctx, "records.timeline.list", ask).await? else { break };
        let entries = page.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
        for e in &entries {
            let at_text = e.get("at").and_then(Value::as_str).unwrap_or_default();
            let at = date_parse(at_text);
            let before_end = end.is_none_or(|end| at.is_some_and(|at| at < end));
            let after_start = start.is_none_or(|start| at.is_some_and(|at| at >= start));
            if before_end && after_start {
                out.push(Activity {
                    kind: e.get("type").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    at: at_text.to_owned(),
                    summary: e.get("summary").and_then(Value::as_str).unwrap_or_default().to_owned(),
                });
            }
        }
        cursor = page.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if let (Some(start), Some(oldest)) = (start, entries.last()) {
            if date_parse(oldest.get("at").and_then(Value::as_str).unwrap_or_default()).is_some_and(|at| at < start) {
                break;
            }
        }
        if cursor.is_none() || out.len() >= ACTIVITY_MAX {
            break;
        }
    }
    out.reverse();
    Ok(out)
}

fn to_fixed_1(x: f64) -> String {
    let lower = (x * 10.0).floor();
    let n = if (x * 10.0 - lower) >= 0.5 { lower + 1.0 } else { lower };
    format!("{:.1}", n / 10.0)
}

fn size(bytes: f64) -> String {
    if bytes < 1024.0 {
        return format!("{} B", madops_base::json::js_number(bytes));
    }
    if bytes < 1024.0 * 1024.0 {
        return format!("{} KB", madops_base::json::js_number((bytes / 1024.0 + 0.5).floor()));
    }
    format!("{} MB", to_fixed_1(bytes / 1024.0 / 1024.0))
}

fn duration(seconds: f64) -> String {
    let m = (seconds / 60.0).floor();
    let s = seconds % 60.0;
    let n = madops_base::json::js_number;
    if m == 0.0 { format!("{} s", n(s)) } else { format!("{} min {} s", n(m), n(s)) }
}

pub fn call_words(call: &Value) -> String {
    let said = |key: &str| text_of(call, key).filter(|t| !t.is_empty()).map(str::to_owned);
    let parts = [
        Some(format!("{} call", if text_of(call, "direction") == Some("inbound") { "Incoming" } else { "Outgoing" })),
        said("result").map(|r| r.replace('-', " ")),
        call.get("durationSeconds").and_then(Value::as_f64).filter(|s| *s != 0.0 || text_of(call, "result") == Some("answered")).map(duration),
        said("outcome"),
        if truthy(call.get("byAiAgent")) { said("aiAgentName").or_else(|| Some("AI agent".to_owned())) } else { None },
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}

fn recording(state: &str) -> Option<&'static str> {
    match state {
        "kept" => Some("Recorded"),
        "stopped" => Some("Recording stopped during the call"),
        "expired" => Some("Recording deleted after the retention period"),
        "not-consented" => Some("Not recorded: no consent"),
        _ => None,
    }
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const SHORT_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec"];

struct Clock {
    zone: String,
}

impl Clock {
    fn wall(&self, at: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(at + offset_at(at, &self.zone)).unwrap_or_default()
    }

    fn day(&self, at: i64) -> String {
        let w = self.wall(at);
        format!("{}, {} {} {}", WEEKDAYS[w.weekday().num_days_from_monday() as usize], w.day(), MONTHS[w.month0() as usize], w.year())
    }

    fn time(&self, at: i64) -> String {
        let w = self.wall(at);
        format!("{:02}:{:02}", w.hour(), w.minute())
    }

    fn short(&self, at: i64) -> String {
        let w = self.wall(at);
        format!("{} {} {}", w.day(), SHORT_MONTHS[w.month0() as usize], w.year())
    }

    fn when(&self, iso: &str) -> String {
        let at = date_parse(iso).unwrap_or_default();
        format!("{} at {}", self.short(at), self.time(at))
    }
}

pub struct ExportedConversation {
    pub contact_id: String,
    pub messages: Vec<Value>,
}

pub struct ExportInput {
    pub conversations: Vec<ExportedConversation>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub within: (Option<i64>, Option<i64>),
    pub now: i64,
    pub owner: String,
}

pub struct ExportedPdf {
    pub bytes: Vec<u8>,
    pub name: String,
}

struct Notes<'a> {
    seams: &'a Seams,
    unshown: bool,
}

impl Notes<'_> {
    fn note(&mut self, text: &str) -> Result<String, Error> {
        if !self.unshown && printable(self.seams, text)?.contains(MISSING) && !text.contains(MISSING) {
            self.unshown = true;
        }
        Ok(text.to_owned())
    }
}

struct Users<'a> {
    ctx: &'a Ctx,
    names: HashMap<String, Option<String>>,
}

impl Users<'_> {
    async fn name(&mut self, id: &str) -> Result<Option<String>, Error> {
        if !self.names.contains_key(id) {
            let got = read_data(self.ctx, "users.get", json!({ "id": id })).await?;
            let name = got.as_ref().and_then(|g| text_of(g, "name")).map(|n| trim(n).to_owned()).filter(|n| !n.is_empty());
            self.names.insert(id.to_owned(), name);
        }
        Ok(self.names.get(id).cloned().flatten())
    }
}

static STATUS_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(not sent|failed|not delivered|cancelled|blocked)(?-u:\b)").expect("status words"));

async fn entry_of(m: &Value, contact_name: &str, business: Option<&str>, users: &mut Users<'_>, time: &str, clock: &Clock, notes: &mut Notes<'_>) -> Result<TranscriptEntry, Error> {
    let direction = text_of(m, "direction").unwrap_or_default();
    let author = m.get("author").filter(|a| !a.is_null());
    let author_kind = author.and_then(|a| text_of(a, "kind"));
    let mut who = if direction == "inbound" {
        contact_name.to_owned()
    } else if author_kind == Some("user") {
        users.name(author.and_then(|a| text_of(a, "id")).unwrap_or_default()).await?.unwrap_or_else(|| "Team member".to_owned())
    } else if author_kind == Some("workflow") || author_kind == Some("workflow-ai-step") {
        "Workflow".to_owned()
    } else if author_kind == Some("live-ai-agent") {
        text_of(m, "aiAgentName").map_or_else(|| "AI agent".to_owned(), |name| format!("{name} (AI)"))
    } else {
        business.unwrap_or("Team").to_owned()
    };
    if truthy(m.get("writtenByAi")) && !who.starts_with("AI") && !who.ends_with("(AI)") {
        who = format!("{who} (AI)");
    }
    let channel = channel_word(text_of(m, "channel").unwrap_or_default()).unwrap_or("App channel");
    let kind = text_of(m, "kind").unwrap_or_default();
    let status = text_of(m, "status").unwrap_or_default();
    let shown_direction = if kind == "call" || kind == "voicemail" {
        ""
    } else if direction == "inbound" {
        " \u{b7} Received"
    } else if not_gone(status).is_some() && status != "complained" {
        ""
    } else {
        " \u{b7} Sent"
    };
    let body = crate::tools::inbox::words_and_link(m);
    let mut entry = TranscriptEntry {
        who,
        meta: format!("{}{shown_direction} \u{b7} {time}", if kind == "voicemail" { "Voicemail" } else { channel }),
        details: None,
        subject: None,
        text: notes.note(&body)?,
        quote: None,
        flag: None,
        files: None,
        activity: None,
    };
    let mut details: Vec<String> = Vec::new();
    let from = text_of(m, "from").filter(|f| !f.is_empty());
    let to = strings_of(m, "to");
    if text_of(m, "channel") == Some("email") && kind == "message" {
        if from.is_some() || !to.is_empty() {
            let to_text = to.join(", ");
            details.push(format!("From {} to {}", text_of(m, "from").unwrap_or("unknown"), if to_text.is_empty() { "unknown" } else { &to_text }));
        }
        let cc = strings_of(m, "cc");
        if !cc.is_empty() {
            details.push(format!("Cc {}", cc.join(", ")));
        }
        if let Some(subject) = text_of(m, "subject").filter(|s| !s.is_empty()) {
            entry.subject = Some(notes.note(subject)?);
        }
    }
    if let Some(c) = m.get("call").filter(|c| truthy(Some(c))) {
        entry.text = call_words(c);
        let said_recording = if truthy(c.get("noVoicemail")) { None } else { recording(text_of(c, "recordingState").unwrap_or_default()) };
        if let Some(r) = said_recording {
            details.push(r.to_owned());
        }
        if truthy(c.get("recordingUnavailable")) || text_of(c, "recordingState") == Some("failed") {
            details.push("The carrier could not save the recording.".to_owned());
        }
        let said = trim(match c.get("transcript") {
            Some(Value::String(t)) => t,
            _ => &body,
        })
        .to_owned();
        if !said.is_empty() {
            entry.quote = Some(TranscriptQuote { label: if kind == "voicemail" { "Voicemail transcript" } else { "Transcript" }.to_owned(), text: notes.note(&said)? });
        } else if let Some(note) = text_of(c, "transcriptNote").filter(|n| !n.is_empty()) {
            details.push(note.to_owned());
        }
    }
    if let Some(rating) = m.get("rating").filter(|r| !r.is_null()) {
        details.push(format!("Rated {} of 5", crate::util::str_of(rating)));
    }
    if !details.is_empty() {
        entry.details = Some(details);
    }
    if let Some(gone) = not_gone(status) {
        let detail = text_of(m, "statusDetail").filter(|d| !d.is_empty());
        entry.flag = Some(match detail {
            None => gone.to_owned(),
            Some(d) if STATUS_WORDS.is_match(d) => d.to_owned(),
            Some(d) => format!("{gone}: {d}"),
        });
    } else if status == "scheduled" {
        if let Some(at) = text_of(m, "scheduledFor").filter(|s| !s.is_empty()) {
            entry.flag = Some(format!("Scheduled for {}", clock.when(at)));
        }
    }
    let attachments = m.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    if !attachments.is_empty() {
        let mut files = Vec::new();
        for a in &attachments {
            let shown = if truthy(a.get("blocked")) { "blocked".to_owned() } else { size(a.get("sizeBytes").and_then(Value::as_f64).unwrap_or(0.0)) };
            files.push(format!("{} ({shown})", notes.note(text_of(a, "fileName").unwrap_or_default())?));
        }
        entry.files = Some(files);
    }
    Ok(entry)
}

static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").expect("marks"));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("not word"));
static EDGE_DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-+|-+$").expect("edge dashes"));

fn file_word(seams: &Seams, text: &str) -> Result<String, Error> {
    let shown = printable(seams, text)?;
    let unmarked = MARKS.replace_all(&shown, "");
    let dashed = NOT_WORD.replace_all(&unmarked, "-");
    let trimmed = EDGE_DASHES.replace_all(&dashed, "");
    let word = to_lower(&slice(&trimmed, 0, Some(60)));
    Ok(if word.is_empty() { "conversation".to_owned() } else { format!("conversation-{word}") })
}

#[allow(clippy::too_many_lines)]
pub async fn export_pdf(ctx: &Ctx, seams: &Seams, input: ExportInput) -> Result<ExportedPdf, Error> {
    let client = match &ctx.tenant.sub_account_id {
        None => None,
        Some(place) => read_data(ctx, "clients.get", json!({ "id": place })).await?,
    };
    let zone = client.as_ref().and_then(|c| text_of(c, "timeZone")).filter(|z| is_time_zone(z)).unwrap_or("UTC").to_owned();
    let business = client.as_ref().and_then(|c| text_of(c, "name")).map(|n| trim(n).to_owned()).filter(|n| !n.is_empty());
    let clock = Clock { zone: zone.clone() };
    let mut users = Users { ctx, names: HashMap::new() };
    let principal = &ctx.tenant.principal;
    let exporter = if principal.kind == PrincipalKind::User { users.name(&principal.id).await? } else { None };
    let mut notes = Notes { seams, unshown: false };

    let mut sections: Vec<TranscriptSection> = Vec::new();
    for conversation in &input.conversations {
        let contact = read_data(ctx, "contacts.get", json!({ "id": conversation.contact_id })).await?;
        let part = |key: &str| contact.as_ref().and_then(|c| text_of(c, key)).filter(|p| !trim(p).is_empty()).map(str::to_owned);
        let full = trim(&[part("firstName"), part("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ")).to_owned();
        let noted = notes.note(&full)?;
        let truthy_text = |key: &str| contact.as_ref().and_then(|c| text_of(c, key)).filter(|v| !v.is_empty()).map(str::to_owned);
        let name = if !noted.is_empty() {
            noted
        } else if let Some(email) = truthy_text("email") {
            email
        } else if let Some(phone) = truthy_text("phone") {
            phone
        } else if let Some(name) = name_alone(ctx, &conversation.contact_id).await? {
            notes.note(&name)?
        } else if let Some(from) = conversation.messages.iter().find(|m| text_of(m, "direction") == Some("inbound") && text_of(m, "from").is_some_and(|f| !f.is_empty() && f != HIDDEN_ADDRESS)).and_then(|m| text_of(m, "from")) {
            from.to_owned()
        } else {
            "Contact".to_owned()
        };
        let activity = activity_of(ctx, &conversation.contact_id, input.within.0, input.within.1).await?;
        enum Item<'a> {
            Message(&'a Value),
            Activity(&'a Activity),
        }
        let mut items: Vec<(String, Item)> = conversation.messages.iter().map(|m| (text_of(m, "at").unwrap_or_default().to_owned(), Item::Message(m))).collect();
        items.extend(activity.iter().map(|a| (a.at.clone(), Item::Activity(a))));
        items.sort_by(|x, y| {
            let a = date_parse(&x.0).map_or(f64::NAN, |v| v as f64);
            let b = date_parse(&y.0).map_or(f64::NAN, |v| v as f64);
            (a - b).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut days: Vec<TranscriptDay> = Vec::new();
        for (at_text, item) in &items {
            let at = date_parse(at_text).unwrap_or_default();
            let label = clock.day(at);
            if days.last().is_none_or(|d| d.label != label) {
                days.push(TranscriptDay { label, entries: Vec::new() });
            }
            let entry = match item {
                Item::Message(m) => entry_of(m, &name, business.as_deref(), &mut users, &clock.time(at), &clock, &mut notes).await?,
                Item::Activity(a) => TranscriptEntry {
                    who: ACTIVITY.iter().find(|(k, _)| *k == a.kind).map_or("Activity", |(_, w)| *w).to_owned(),
                    meta: clock.time(at),
                    details: None,
                    subject: None,
                    text: notes.note(&a.summary)?,
                    quote: None,
                    flag: None,
                    files: None,
                    activity: Some(true),
                },
            };
            if let Some(day) = days.last_mut() {
                day.entries.push(entry);
            }
        }
        let first = conversation.messages.first();
        let last = conversation.messages.last();
        let span = match (first, last) {
            (Some(first), Some(last)) => {
                let a = clock.short(date_parse(text_of(first, "at").unwrap_or_default()).unwrap_or_default());
                let b = clock.short(date_parse(text_of(last, "at").unwrap_or_default()).unwrap_or_default());
                Some(if a == b { a } else { format!("{a} to {b}") })
            }
            _ => None,
        };
        let count = conversation.messages.len();
        let reach: Vec<String> = ["email", "phone"].iter().filter_map(|k| truthy_text(k)).collect();
        let tally: Vec<String> = [Some(format!("{count} {}", if count == 1 { "entry" } else { "entries" })), span].into_iter().flatten().collect();
        let lines: Vec<String> = [reach.join(" \u{b7} "), tally.join(" \u{b7} ")].into_iter().filter(|l| !l.is_empty()).collect();
        let dated = input.from.as_deref().is_some_and(|f| !f.is_empty()) || input.to.as_deref().is_some_and(|t| !t.is_empty());
        sections.push(TranscriptSection {
            heading: name,
            lines,
            days,
            empty: if dated { "Nothing in this conversation falls in the dates asked for." } else { "This conversation has no messages." }.to_owned(),
        });
    }

    let dated = input.from.as_deref().is_some_and(|f| !f.is_empty()) || input.to.as_deref().is_some_and(|t| !t.is_empty());
    let range = if dated {
        format!(" \u{b7} Dates {} to {}", input.from.as_deref().unwrap_or("from the start"), input.to.as_deref().unwrap_or("today"))
    } else {
        String::new()
    };
    let unshown = if notes.unshown {
        format!(" Characters this PDF cannot show yet (Chinese, Japanese and Korean) appear as {MISSING}; the CSV export keeps them.")
    } else {
        String::new()
    };
    let intro: Vec<String> = [
        business.clone().unwrap_or_default(),
        format!("Exported {}{} \u{b7} Times in {zone}{range}", clock.when(&iso_ms(input.now)), exporter.map(|e| format!(" by {e}")).unwrap_or_default()),
        format!("Internal comments are left out.{unshown}"),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect();
    let single = sections.len() == 1;
    let title = if single { format!("Conversation with {}", sections[0].heading) } else { format!("{} conversations", sections.len()) };
    let file_stem = if single { file_word(seams, &sections[0].heading)? } else { "conversations".to_owned() };
    let footer = [Some(title.clone()), business].into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    let job = TranscriptJob { title, saved_at: iso_ms(input.now), intro, sections, footer, max_pages: EXPORT_MAX_PAGES };
    let owned_seams = seams.clone();
    let owner = input.owner.clone();
    let out = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    match render_transcript(&owned_seams, &job, TranscriptOptions { sandbox: None, owner: Some(owner) }).await {
                        Ok(done) => Ok(json!({ "bytes": base64::engine::general_purpose::STANDARD.encode(&done.bytes), "pages": done.pages })),
                        Err(RenderError::Refusal(refusal)) => Err(Error::Tool(refused(&refusal.message))),
                        Err(RenderError::Failed(error)) => Err(error),
                    }
                })
            }),
            Some(OutsideOptions { limit_seconds: Some(60), again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(out.get("bytes").and_then(Value::as_str).unwrap_or_default()).unwrap_or_default();
    let stamp = slice(&iso_ms(input.now), 0, Some(10));
    Ok(ExportedPdf { bytes, name: format!("{file_stem}-{stamp}.pdf") })
}

fn refused(message: &str) -> ToolError {
    invalid("conversationIds", format!("{message} Export fewer conversations or a shorter date range, or export a CSV."))
}
