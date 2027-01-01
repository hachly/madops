// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::indexmap::IndexMap;
use madops_base::js::{date_parse, js_keys};
use madops_base::kit::HIDDEN;
use madops_base::kit::approvals::details_schema;
use madops_base::kit::hide_sign_ins_in;
use madops_base::json::js_number;
use madops_base::record::merge::last_word;
use madops_base::record::{LoadFields, Place, acting_user, db_of, hidden_keys, json_param, load_fields, named_records, place_today, rows};
use madops_base::shared::html_text::whole_text;
use madops_base::shared::money::display;
use madops_base::shared::person_name::{one_line, quote};
use madops_base::shared::wall_clock::{add_days, instant_at};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Exposure, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::typed_secrets::without_typed_secrets;
use madops_base::z::{self, Def, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::notifications::emails::spoken_instant;
use crate::people::{clock_for, time_zone_for};
use crate::util::{defaults, id, platform_of, platform_tool};

const READS_EACH: usize = 12;
const READS_BRIEF: usize = 4;
const IDS_EACH: usize = 200;
const NAMES_SAID: usize = 3;
const NAMES_LISTED: usize = 20;

const UNSEEN: &str = "one you can\u{2019}t see, or that is gone";
const UNNAMED: &str = "one with no name";
const UNREAD: &str = "Can\u{2019}t be named here";
const FINAL: &str = "This can\u{2019}t be undone.";
const UNTYPED_MESSAGE: &str = "Send a message";
const NOTICE: &str = "Some places require callers to be told that an AI is speaking, or that the call is recorded. That is yours to check.";
const WALLET_PAYS: &str = "From then on the client\u{2019}s own Wallet pays. When it can\u{2019}t, that usage stops until money is added.";
const WALLET_MAY_PAY: &str = "If the setting that applies next is billed to the client\u{2019}s own Wallet, it pays from then on. When it can\u{2019}t, that usage stops until money is added.";
const PARTLY_HIDDEN: &str = "Your Role hides part of this request from you.";

const MONEY_VERBS: [&str; 6] = ["Refund", "Charge", "Pay", "Buy", "Top", "Withdraw"];
const PLAIN_VERBS: &[&str] = &[
    "Accept", "Add", "Answer", "Apply", "Approve", "Archive", "Ask", "Assign", "Award", "Ban", "Block", "Book", "Buy", "Call", "Cancel", "Change", "Charge", "Clear", "Clone", "Close", "Complete", "Confirm",
    "Connect", "Copy", "Create", "Decline", "Delete", "Deploy", "Disconnect", "Download", "Draft", "Duplicate", "Email", "Empty", "End", "Enrol", "Erase", "Export", "Finish", "Fulfil", "Generate",
    "Hide", "Hold", "Import", "Install", "Invite", "Issue", "Join", "Link", "Lock", "Make", "Mark", "Merge", "Move", "Pause", "Pay", "Post", "Publish", "Purge", "Queue", "Record", "Redeem", "Refund", "Register", "Release", "Remind",
    "Remove", "Rename", "Reopen", "Replace", "Reply", "Resend", "Reset", "Restart", "Restore", "Resume", "Retry", "Revoke", "Rotate", "Run", "Save", "Schedule", "Send", "Set", "Share", "Start", "Stop", "Submit", "Tag",
    "Transfer", "Uninstall", "Unlink", "Unpublish", "Untag", "Upgrade", "Upload", "Withdraw",
];
const WORDS_KEYS: [&str; 20] = [
    "body", "text", "source", "content", "prompt", "message", "subject", "title", "name", "label", "description", "note", "notes", "reason", "instructions", "question", "answer", "comment", "greeting", "wording",
];
const OPEN_KEYS: [&str; 12] = [
    "rights", "selection", "action", "fields", "changes", "values", "patch", "settings", "data", "input", "set", "person"];
const FIXED_KEYS: [&str; 18] = [
    "selection", "id", "ids", "recordId", "recordIds", "contactId", "contactIds", "kind", "type", "channel", "timeZone", "currency", "country", "module", "source", "format", "locale", "language",
];
const ACTED_ON: [&str; 6] = ["id", "recordId", "contactId", "ids", "recordIds", "contactIds"];
const TIME_KEYS: [&str; 6] = ["start", "startsAt", "startAt", "scheduledAt", "sendAt", "publishAt"];

const HELD_IN: [(&str, &str); 10] = [
    ("custom-field-folders", "custom-fields"),
    ("email-senders", "email-domains"),
    ("ivrs", "ivr"),
    ("media.folders", "media.files"),
    ("memberships.channels", "memberships.communities"),
    ("memberships.lessons", "memberships.courses"),
    ("payments.prices", "payments.products"),
    ("prices", "payments.products"),
    ("stages", "pipelines"),
    ("variants", "payments.products"),
];
const SCREENS: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "calendars.",
        &[
            ("durationMinutes", "Appointment length", ""),
            ("durations", "Other lengths bookers can choose", ""),
            ("slotIntervalMinutes", "A slot starts every", ""),
            ("seats", "Seats per time", "1"),
            ("assignment.mode", "Booked as", ""),
            ("assignment.userIds", "Who is booked", ""),
            ("assignment.bookerPicks", "Booker picks the person", ""),
            ("resources", "Resources", ""),
            ("noticeMinutes", "Minimum notice", "0"),
            ("windowDays", "How far ahead", ""),
            ("bufferBeforeMinutes", "Buffer before", "0"),
            ("bufferAfterMinutes", "Buffer after", "0"),
            ("payment.price", "Price", ""),
            ("payment.deposit", "Deposit", ""),
            ("payment.paymentAccountId", "Paid into", ""),
            ("payment.holdSeconds", "Hold an unpaid time for", ""),
            ("payment.refundFullHoursBefore", "Full refund on a cancel up to", ""),
            ("payment.chargeRestHoursBefore", "Charge the rest", ""),
            ("locations", "Where it happens", ""),
            ("hours.weekly", "Open", ""),
            ("hours.timeZone", "Time zone of the hours", ""),
            ("selfServiceUntilHours", "Change or cancel cut-off", ""),
            ("maxPerDay", "Maximum appointments per day", ""),
            ("followsBusiness", "Follows the business\u{2019}s time zone and hours", "true"),
            ("active", "Takes bookings", "true"),
            ("published", "Booking page is live", "true"),
            ("allowGuests", "Bookers may add guests", "true"),
            ("notifyStaff", "Tell the assigned staff", ""),
            ("window", "Send only between", ""),
        ],
    ),
    ("custom-field", &[("kind", "For", "")]),
    ("metrics.custom.", &[("dateBy", "Counts by", "createdAt")]),
    ("sites.projects.", &[("id", "Site", ""), ("projectId", "Site", "")]),
    ("live-ai-agents.", &[("id", "AI agent", ""), ("handoff.userId", "Hands over to", ""), ("transfer.userId", "Transfers calls to", ""), ("visibleFields", "Fields it reads", "")]),
    (
        "workflows.",
        &[
            ("type", "Kind of messages", ""),
            ("ids", "Workflows", ""),
            ("settings.reentry", "Allow re-entry", "false"),
            ("settings.endOnReply", "Stop on response", "false"),
            ("settings.continueOnCancel", "Carry on when an appointment is cancelled", "false"),
            ("settings.allowMultipleOpportunities", "Allow multiple opportunities", "false"),
            ("settings.markAsRead", "Mark as read", "false"),
            ("settings.timeZone", "Time zone for waits", "contact"),
            ("settings.senders", "Sender details", ""),
        ],
    ),
];
const SCREEN_CHOICES: [(&str, &str); 4] = [("createdAt", "Day added"), ("one", "One person"), ("collective", "Collective (everyone attends)"), ("sub-account", "Sub-account\u{2019}s time zone")];
const UNITS: [&str; 7] = ["Minutes", "Seconds", "Hours", "Days", "Weeks", "Months", "Percent"];
const FILLS: [(&str, &str); 7] = [
    ("booking.start", "Date and time"),
    ("booking.calendar", "Calendar name"),
    ("booking.with", "Who it is with"),
    ("booking.location", "Place or video link"),
    ("booking.manageLink", "Link to change or cancel"),
    ("booking.link", "Booking page link"),
    ("review_link", "Review link"),
];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|error| unreachable!("{pattern}: {error}"))
}

static INSTANT: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,9})?)?(Z|[+-]\d{2}:\d{2})$"));
static WALL_TIME: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{4}-\d{2}-\d{2}(T\d{2}:\d{2}(:\d{2})?)?$"));
static CLOCK_TIME: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{2}:\d{2}(:\d{2})?$"));
static FILL: LazyLock<Regex> = LazyLock::new(|| re(r"\{\{\s*([A-Za-z0-9_.\-]+)\s*(?:\|[^{}]*)?\}\}"));
static SLUG: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z][a-z0-9]*([-_.][a-z0-9]+)*$"));

pub(super) fn upper(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

pub(super) fn spaced(key: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in key.chars() {
        if matches!(c, '-' | '_' | '.') {
            out.push(' ');
        } else {
            if c.is_ascii_uppercase() && (before.is_ascii_lowercase() || before.is_ascii_digit()) {
                out.push(' ');
            }
            out.push(c.to_ascii_lowercase());
        }
        before = c;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unit_of(key: &str) -> Option<(&'static str, &str, &'static str)> {
    let (rest, side) = ["Before", "After"].into_iter().find_map(|side| Some((key.strip_suffix(side)?, side))).unwrap_or((key, ""));
    UNITS.into_iter().find_map(|unit| {
        let stem = rest.strip_suffix(unit).or_else(|| (!side.is_empty() && rest == unit.to_lowercase()).then_some(""))?;
        (!stem.is_empty() || !side.is_empty()).then_some((unit, stem, side))
    })
}

pub(super) fn time_words(amount: f64, unit: &str) -> Option<String> {
    let unit = unit.trim_end_matches('s').to_lowercase();
    let counted = |n: f64, unit: &str| format!("{} {unit}{}", js_number(n), if n == 1.0 { "" } else { "s" });
    let each = match unit.as_str() {
        "second" => 1.0,
        "minute" => 60.0,
        "hour" => 3_600.0,
        "day" => 86_400.0,
        "week" | "month" | "year" => return Some(counted(amount, &unit)),
        _ => return None,
    };
    let mut left = (amount * each).round();
    let mut said = Vec::new();
    for (unit, holds) in [("day", 86_400.0), ("hour", 3_600.0), ("minute", 60.0), ("second", 1.0)] {
        let count = (left / holds).floor();
        if count > 0.0 {
            said.push(counted(count, unit));
            left -= count * holds;
        }
    }
    Some(if said.is_empty() { "None".to_owned() } else { said.join(" ") })
}

pub(super) fn day_name(day: &str) -> String {
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"].into_iter().find(|name| !day.is_empty() && name.to_lowercase().starts_with(day)).unwrap_or(day).to_owned()
}

fn without_id(key: &str) -> &str {
    ["Ids", "Id"].iter().find_map(|end| key.strip_suffix(end)).filter(|rest| !rest.is_empty()).unwrap_or(key)
}

fn kind_of(key: &str) -> String {
    match kebab(without_id(key)).as_str() {
        "payment-method" => "card".to_owned(),
        "client" => "sub-account".to_owned(),
        "developer-app" => "app".to_owned(),
        "user" => "person".to_owned(),
        other => other.to_owned(),
    }
}

fn key_words(key: &str) -> String {
    match key {
        "body" | "text" => return "message".to_owned(),
        "html" => return "text".to_owned(),
        "local" => return "time".to_owned(),
        "id" | "recordId" => return "record".to_owned(),
        "ids" | "recordIds" => return "records".to_owned(),
        _ => {}
    }
    let plural = key.ends_with("Ids");
    let bare = without_id(key);
    let bare = bare.strip_suffix("At").or_else(|| bare.strip_suffix("Micros")).filter(|rest| !rest.is_empty()).unwrap_or(bare);
    let words = spaced(bare).replace("sub account", "sub-account");
    if plural { plural_of(&words) } else { words }
}

fn plural_of(word: &str) -> String {
    if word.ends_with('s') {
        word.to_owned()
    } else if let Some(stem) = word.strip_suffix('y').filter(|stem| !stem.ends_with(['a', 'e', 'o', 'u'])) {
        format!("{stem}ies")
    } else {
        format!("{word}s")
    }
}

fn singular_of(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        format!("{stem}y")
    } else {
        word.strip_suffix('s').filter(|_| !word.ends_with("ss")).unwrap_or(word).to_owned()
    }
}

fn kebab(word: &str) -> String {
    spaced(word).replace(' ', "-")
}

fn outside_quotes(text: &str) -> String {
    let mut inside = false;
    text.chars()
        .filter(|c| {
            inside = (inside || *c == '\u{201c}') && *c != '\u{201d}';
            !inside
        })
        .collect()
}

pub(super) fn choice_words(value: &str) -> String {
    match value {
        "sms" => return "SMS".to_owned(),
        "mms" => return "MMS".to_owned(),
        "rcs" => return "RCS".to_owned(),
        "whatsapp" => return "WhatsApp".to_owned(),
        "tiktok" => return "TikTok".to_owned(),
        "linkedin" => return "LinkedIn".to_owned(),
        "youtube" => return "YouTube".to_owned(),
        _ => {}
    }
    upper(&spaced(value))
}

fn holds_only(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|map| map.keys().all(|key| keys.contains(&key.as_str())))
}

pub(super) fn money_text(value: &Value) -> Option<String> {
    if !holds_only(value, &["amountMicros", "currency", "description"]) && !holds_only(value, &["amount", "currency", "description"]) {
        return None;
    }
    let currency = value.get("currency")?.as_str()?;
    let micros = match value.get("amountMicros") {
        Some(micros) => micros.as_f64().or_else(|| micros.as_str()?.parse().ok())?,
        None => value.get("amount")?.as_f64()? * 1_000_000.0,
    };
    Some(display(micros.round() as i128, currency))
}

fn base_of(schema: &Schema) -> Schema {
    let mut at = schema.clone();
    loop {
        let next = match at.def() {
            Def::Optional(s) | Def::Nullable(s) | Def::Default(s, _) | Def::Prefault(s, _) | Def::Catch(s, _) | Def::NonOptional(s) | Def::Readonly(s) | Def::Pipe(s, _) => s.clone(),
            _ => return at,
        };
        at = next;
    }
}

fn schema_in(schema: Option<&Schema>, key: &str) -> Option<Schema> {
    base_of(schema?).field(key).map(base_of)
}

fn choices_of(schema: Option<&Schema>) -> Option<Vec<String>> {
    match schema?.def() {
        Def::Enum(values) | Def::Literal(values) if values.len() > 1 => values.iter().map(|v| v.as_str().map(str::to_owned)).collect(),
        Def::Union(options) => {
            let all: Option<Vec<Vec<String>>> = options
                .iter()
                .map(|o| match base_of(o).def() {
                    Def::Enum(values) | Def::Literal(values) => values.iter().map(|v| v.as_str().map(str::to_owned)).collect(),
                    _ => None,
                })
                .collect();
            all.map(|lists| lists.concat()).filter(|list| list.len() > 1)
        }
        _ => None,
    }
}

fn usual_of(schema: &Schema, key: &str) -> Option<Value> {
    let mut at = base_of(schema).field(key)?.clone();
    loop {
        let next = match at.def() {
            Def::Default(_, value) => return Some(value.clone()),
            Def::Optional(s) | Def::Nullable(s) | Def::NonOptional(s) | Def::Readonly(s) => s.clone(),
            _ => return None,
        };
        at = next;
    }
}

fn free_words(key: &str, schema: Option<&Schema>) -> bool {
    WORDS_KEYS.contains(&key) && choices_of(schema).is_none()
}

#[derive(Clone, Default)]
pub(super) struct Thing {
    word: String,
    name: Option<String>,
    nameless: bool,
    worth: Option<String>,
    used: Option<String>,
    account: Option<String>,
    person: Option<String>,
    is_person: bool,
    is_record: bool,
}

impl Thing {
    fn known(&self) -> bool {
        self.name.is_some() || self.nameless || self.worth.is_some() || self.person.is_some()
    }

    fn quoted(&self) -> Option<String> {
        self.name.as_deref().map(quote)
    }

    fn as_person(&self) -> Option<String> {
        self.quoted().or_else(|| self.nameless.then(|| format!("a {} with no name", self.word)))
    }

    fn after_noun(&self) -> Option<String> {
        if let Some(name) = self.quoted().or_else(|| self.nameless.then(|| "with no name".to_owned())) {
            return Some(self.person.iter().fold(name, |name, person| format!("{name} for {person}")));
        }
        match (&self.worth, &self.person) {
            (Some(worth), Some(person)) => Some(format!("of {worth} from {person}")),
            (Some(worth), None) => Some(format!("of {worth}")),
            (None, Some(person)) => Some(format!("with {person}")),
            (None, None) => None,
        }
    }

    fn listed(&self) -> String {
        let name = self.name.clone().or_else(|| self.nameless.then(|| upper(UNNAMED)));
        let parts: Vec<String> = [name, self.worth.clone(), self.person.clone()].into_iter().flatten().collect();
        if parts.is_empty() { upper(UNSEEN) } else { parts.join(", ") }
    }
}

pub(super) struct Reader {
    ctx: Ctx,
    place: Option<Place>,
    tools: Vec<Arc<Tool>>,
    zone: String,
    clock: String,
    read: HashMap<(String, String), Option<Value>>,
}

pub(super) struct Described {
    things: HashMap<String, Thing>,
    unread: HashSet<String>,
    pub(super) fields: HashMap<String, Option<String>>,
    zone: Option<String>,
    currency: Option<String>,
    pub(super) in_millionths: HashSet<String>,
}

impl Described {
    pub(super) fn names(&self, word: &str) -> bool {
        self.things.contains_key(word) || self.unread.contains(word) || self.fields.contains_key(word)
    }
}

fn own_kind(text: &str) -> Option<&str> {
    text.strip_prefix("custom:").filter(|id| is_uuid(id))
}

fn ids_in(value: &Value, key: &str, out: &mut IndexMap<String, String>) {
    if out.len() >= IDS_EACH {
        return;
    }
    match value {
        Value::String(text) if is_uuid(text) => {
            out.entry(text.clone()).or_insert_with(|| key.to_owned());
        }
        Value::String(text) if own_kind(text).is_some() => {
            let word = if matches!(key, "metric" | "metrics") { "metricId" } else { "customObjectId" };
            out.entry(own_kind(text).unwrap_or_default().to_owned()).or_insert_with(|| word.to_owned());
        }
        Value::Array(items) => items.iter().for_each(|item| ids_in(item, key, out)),
        Value::Object(map) => {
            for (inner, value) in map {
                ids_in(value, inner, out);
            }
        }
        _ => {}
    }
}

fn object_in(answer: &Value, id: &str) -> Option<Value> {
    match answer {
        Value::Array(items) => items.iter().find_map(|item| object_in(item, id)),
        Value::Object(map) if map.get("id").and_then(Value::as_str) == Some(id) => Some(answer.clone()),
        Value::Object(map) => map.values().find_map(|inner| object_in(inner, id)).map(|mut part| {
            if let (None, Some(name)) = (name_in(&part), map.get("name")) {
                part["name"] = name.clone();
            }
            part
        }),
        _ => None,
    }
}

fn name_in(object: &Value) -> Option<String> {
    let text = |key: &str| object.get(key).and_then(Value::as_str).map(one_line).filter(|t| !t.is_empty());
    let person = [text("firstName"), text("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let card = text("last4").map(|last4| format!("{} ending {last4}", text("brand").map_or("Card".to_owned(), |brand| choice_words(&brand))));
    text("name")
        .or_else(|| text("title"))
        .or_else(|| (!person.is_empty()).then_some(person))
        .or(card)
        .or_else(|| ["email", "number", "phone", "label", "subject", "hostname", "code", "domain", "address", "host", "singular", "text", "body", "url"].iter().find_map(|key| text(key)))
        .filter(|name| !is_uuid(name))
}

fn used_in(object: &Value) -> Option<String> {
    let on: Vec<String> = object
        .get("usage")?
        .as_object()?
        .iter()
        .filter_map(|(kind, count)| Some((kind, count.as_i64().filter(|n| *n > 0)?)))
        .map(|(kind, n)| format!("{n} {}", if n == 1 { upper(&spaced(kind)) } else { plural_of(&upper(&spaced(kind))) }))
        .collect();
    (!on.is_empty()).then(|| on.join(", "))
}

impl Reader {
    pub(super) fn tool(&self, name: &str) -> Option<&Arc<Tool>> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    fn readers(&self, tool: &str, key: &str) -> Vec<(String, String, bool)> {
        let parts: Vec<&str> = tool.split('.').collect();
        let area = parts[0];
        let mut stems: Vec<(String, bool)> = Vec::new();
        if key == "id" || key == "ids" {
            for end in (1..parts.len()).rev() {
                stems.push((parts[..end].join("."), true));
            }
        } else {
            let word = match kebab(without_id(key)).as_str() {
                "payment-method" => "card".to_owned(),
                "sub-account" => "client".to_owned(),
                other => other.to_owned(),
            };
            if word == "payment-account" {
                stems.push(("payments.accounts".to_owned(), true));
            }
            let last = word.rsplit('-').next().unwrap_or(&word).to_owned();
            let families: BTreeSet<&str> = self.tools.iter().filter_map(|t| t.name.strip_suffix(".get").or_else(|| t.name.strip_suffix(".list"))).collect();
            for word in [word, last].map(|word| plural_of(&word)) {
                stems.extend([(format!("{area}.{word}"), true), (word.clone(), true)]);
                let ends = [format!(".{word}"), format!("-{word}")];
                let (near, far): (Vec<&str>, Vec<&str>) = families.iter().filter(|family| ends.iter().any(|end| family.ends_with(end))).partition(|family| family.split('.').next() == Some(area));
                stems.extend(near.into_iter().chain(far).map(|family| (family.to_owned(), false)));
            }
        }
        let mut out: Vec<(String, String, bool)> = Vec::new();
        for (stem, own) in stems {
            let word = spaced(&singular_of(stem.rsplit('.').next().unwrap_or(&stem)));
            let holder = HELD_IN.iter().find(|(part, _)| *part == stem).map(|(_, holder)| *holder);
            for name in [Some(stem.as_str()), holder].into_iter().flatten().flat_map(|family| ["get", "list"].map(|end| format!("{family}.{end}"))) {
                let read = self.tool(&name).filter(|t| t.action_class == ActionClass::Read && t.nested_in.is_none() && t.spends.is_none() && t.principals.contains(&PrincipalKind::User));
                if let Some(read) = read.filter(|_| !out.iter().any(|(known, ..)| *known == name)) {
                    out.push((name, word.clone(), own && holder.is_none() && read.input.field("id").is_some()));
                }
            }
        }
        out
    }

    async fn estimate_expiry(&self) -> Result<Option<Value>, Error> {
        let (Some(place), Some(settings)) = (&self.place, self.call("payments.settings.get", json!({})).await?) else { return Ok(None) };
        let Some(days) = settings["invoicing"]["estimates"]["expiryDays"].as_i64() else { return Ok(None) };
        Ok(Some(json!({ "expiresOn": add_days(&place_today(db_of(&self.ctx)?, place, self.ctx.now()).await?, days) })))
    }

    async fn call(&self, tool: &str, input: Value) -> Result<Option<Value>, Error> {
        let sub_account_id = match (&self.ctx.tenant.sub_account_id, &self.place) {
            (None, Some(place)) => Some(place.sub_account_id.clone()),
            _ => None,
        };
        let answer = self.ctx.tools().call_with(tool, input, NestedCallOptions { sub_account_id, ..NestedCallOptions::default() }).await?;
        Ok(match answer {
            CallResult::Ok { data, .. } => Some(data),
            CallResult::Err(_) => None,
        })
    }

    async fn find(&mut self, tool: &str, key: &str, id: &str, inputs: &[&Value], left: &mut usize) -> Result<Option<(String, Value)>, Error> {
        for (read, word, _) in self.readers(tool, key) {
            let mut ask = Map::new();
            for (field, schema) in self.tool(&read).and_then(|t| t.input.shape()).into_iter().flatten() {
                if field == "id" {
                    ask.insert(field.clone(), json!(id));
                } else if !matches!(schema.def(), Def::Optional(_) | Def::Default(..)) {
                    ask.extend(inputs.iter().find_map(|input| Some((field.clone(), input.get(field)?.clone()))));
                }
            }
            let asked = (read.clone(), Value::Object(ask.clone()).to_string());
            if !self.read.contains_key(&asked) {
                if *left == 0 {
                    return Ok(None);
                }
                *left -= 1;
                let answer = self.call(&read, Value::Object(ask)).await?;
                self.read.insert(asked.clone(), answer);
            }
            if let Some(found) = self.read.get(&asked).and_then(Option::as_ref).and_then(|answer| object_in(answer, id)) {
                return Ok(Some((word, found)));
            }
        }
        Ok(None)
    }

    async fn records(&self, ids: &[String]) -> Result<HashMap<String, Thing>, Error> {
        let Some(place) = &self.place else { return Ok(HashMap::new()) };
        Ok(named_records(&self.ctx, place, ids)
            .await?
            .into_iter()
            .map(|(id, r)| {
                let name = r.name.filter(|_| r.seen).map(|name| one_line(&name)).filter(|name| !name.is_empty());
                (id, Thing { is_person: r.kind == "contact", word: r.word, nameless: r.seen && name.is_none(), name, is_record: true, ..Thing::default() })
            })
            .collect())
    }

    async fn describe(&mut self, tool: &str, inputs: &[&Value], mut left: usize) -> Result<Described, Error> {
        let mut named: IndexMap<String, String> = IndexMap::new();
        inputs.iter().for_each(|input| ids_in(input, "id", &mut named));
        let ids: Vec<String> = named.keys().cloned().collect();
        let mut things = if ids.is_empty() { HashMap::new() } else { self.records(&ids).await? };
        let rest = |things: &HashMap<String, Thing>| -> Vec<String> { ids.iter().filter(|id| !things.contains_key(*id)).cloned().collect() };
        let db = db_of(&self.ctx)?.clone();
        for (word, sql) in [
            ("person", "SELECT id::text AS id, name FROM users WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) AND name <> ''"),
            ("Sub-account", "SELECT id::text AS id, name FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[]) AND id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])"),
        ] {
            let left = rest(&things);
            if left.is_empty() {
                break;
            }
            for row in rows(&db, sql, &[Param::array(&left)]).await? {
                let name = Some(one_line(&row.string("name"))).filter(|name| !name.is_empty());
                things.insert(row.string("id"), Thing { word: word.to_owned(), nameless: name.is_none(), name, is_person: word == "person", ..Thing::default() });
            }
        }
        let mut fields: HashMap<String, Option<String>> = HashMap::new();
        if let Some(place) = &self.place {
            let defs = load_fields(&db, place, None, LoadFields { deleted: true, lock: false }).await?;
            let hidden = hidden_keys(&defs, &self.ctx.visibility);
            for def in defs {
                let name = (!hidden.contains(&def.key)).then(|| one_line(&def.name));
                fields.entry(def.key).or_insert_with(|| name.clone());
                fields.insert(def.id, name);
            }
        }
        let mut unread: HashSet<String> = HashSet::new();
        let mut about: Vec<(String, String)> = Vec::new();
        let given = |key: &str| inputs.iter().find_map(|input| input.get(key)?.as_str().map(str::to_owned));
        let (mut zone, mut currency) = (given("timeZone"), given("currency"));
        for (id, key) in &named {
            let affiliate = things.get(id).is_some_and(|thing| thing.word == "affiliate");
            let key = if affiliate { "affiliateId" } else { key };
            if !affiliate && things.contains_key(id) || fields.contains_key(id) {
                continue;
            }
            let Some((word, found)) = self.find(tool, key, id, inputs, &mut left).await? else {
                if !affiliate && (left == 0 || !self.readers(tool, key).iter().any(|(.., gone)| *gone)) {
                    unread.insert(id.clone());
                }
                continue;
            };
            let worth = ["amount", "total", "price"].iter().find_map(|key| money_text(found.get(*key)?));
            zone = zone.or_else(|| Some(found.get("timeZone")?.as_str()?.to_owned()));
            currency = currency.or_else(|| Some(found.get("currency")?.as_str()?.to_owned()));
            let signer = found["recipients"].as_array().filter(|all| all.len() == 1).map_or(&Value::Null, |all| &all[0]["contactId"]);
            let whose = [&found["contactId"], signer, &found["post"]["authorId"], &found["target"]["id"]].into_iter().find_map(Value::as_str);
            about.extend(whose.map(|contact| (id.clone(), contact.to_owned())));
            let account = match found.get("paymentAccountId").and_then(Value::as_str) {
                Some(account) => self.find(tool, "paymentAccountId", account, inputs, &mut left).await?.and_then(|(_, account)| name_in(&account).or_else(|| account["provider"].as_str().map(upper))),
                None => None,
            };
            let name = name_in(&found).filter(|_| !affiliate).or_else(|| found["provider"].as_str().filter(|_| word == "account").map(upper));
            things.insert(id.clone(), Thing { word, nameless: name.is_none() && worth.is_none() && whose.is_none(), name, worth, used: used_in(&found), account, ..Thing::default() });
        }
        if !about.is_empty() {
            let contacts: Vec<String> = about.iter().map(|(_, contact)| contact.clone()).collect::<HashSet<_>>().into_iter().collect();
            let people = self.records(&contacts).await?;
            for (id, contact) in about {
                if let (Some(thing), Some(person)) = (things.get_mut(&id), people.get(&contact)) {
                    if thing.word == "affiliate" {
                        thing.name.clone_from(&person.name);
                        continue;
                    }
                    thing.person = Some(person.as_person().unwrap_or_else(|| "a Contact you can\u{2019}t see".to_owned()));
                }
            }
        }
        Ok(Described { things, unread, fields, zone, currency, in_millionths: HashSet::new() })
    }

    fn local(&self, at: &Value, zone: Option<&str>) -> Option<String> {
        if !holds_only(at, &["date", "time", "offset"]) {
            return None;
        }
        let (date, time) = (at.get("date")?.as_str()?, at.get("time")?.as_str()?);
        if !CLOCK_TIME.is_match(time) {
            return None;
        }
        if let Some(offset) = at.get("offset").and_then(Value::as_str) {
            return self.instant(&format!("{date}T{time}{offset}"));
        }
        match zone {
            Some(zone) if WALL_TIME.is_match(date) => Some(spoken_instant(instant_at(date, time, zone), &self.zone, &self.clock)),
            _ => self.instant(&format!("{date}T{time}")),
        }
    }

    fn instant(&self, text: &str) -> Option<String> {
        if INSTANT.is_match(text) {
            return Some(spoken_instant(date_parse(text)?, &self.zone, &self.clock));
        }
        if !WALL_TIME.is_match(text) {
            return None;
        }
        let dated = text.len() == 10;
        let at = date_parse(&if dated { format!("{text}T00:00:00Z") } else { format!("{text}Z") })?;
        let said = spoken_instant(at, "UTC", &self.clock);
        let said = said.strip_suffix(" UTC").unwrap_or(&said);
        Some(if dated { said.rsplit_once(" at ").map_or(said, |(day, _)| day) } else { said }.to_owned())
    }
}

pub(super) struct Teller<'a> {
    pub(super) reader: &'a Reader,
    name: &'a str,
    pub(super) known: &'a Described,
    preview: bool,
}

pub(super) struct Detail {
    label: String,
    value: String,
    edit: Option<Value>,
}

impl Detail {
    pub(super) fn plain(label: &str, value: String) -> Self {
        Self { label: label.to_owned(), value, edit: None }
    }

    fn out(self) -> Value {
        json!({ "label": self.label, "value": self.value, "edit": self.edit })
    }
}

fn listed(mut names: Vec<String>, shown: usize, between: &str) -> String {
    let more = names.len().saturating_sub(shown);
    names.truncate(shown);
    let said = names.join(between);
    if more > 0 { format!("{said} and {more} more") } else { said }
}

fn scalars(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(|item| !item.is_object() && !item.is_array()))
}

fn holds_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.values().all(holds_nothing),
        _ => false,
    }
}

impl Teller<'_> {
    fn screen(&self, path: &[String]) -> Option<&'static (&'static str, &'static str, &'static str)> {
        let at = path.join(".");
        let of = SCREENS.iter().find(|(area, _)| self.name.starts_with(area))?.1;
        of.iter().find(|(field, ..)| at == *field || at.strip_suffix(field).is_some_and(|before| before.ends_with('.')))
    }

    fn changes_nothing(&self, path: &[String], value: &Value, schema: Option<&Schema>) -> bool {
        if self.preview {
            return false;
        }
        if path.last().and_then(|key| usual_of(schema?, key)).as_ref() == Some(value) {
            return true;
        }
        let usual = self.screen(path).is_some_and(|(_, _, usual)| !usual.is_empty() && *usual == value.as_str().map_or_else(|| value.to_string(), str::to_owned));
        self.name.ends_with(".create") && (usual || holds_nothing(value))
    }

    fn label(&self, path: &[String], value: &Value) -> Option<String> {
        let last = path.last()?;
        if let Some((_, label, _)) = self.screen(path) {
            return Some((*label).to_owned());
        }
        let in_fields = path.len() > 1 && path[path.len() - 2] == "fields";
        if let Some(name) = self.known.fields.get(last).filter(|_| in_fields || is_uuid(last)) {
            return Some(name.clone().unwrap_or_else(|| "A field you can\u{2019}t see".to_owned()));
        }
        if is_uuid(last) {
            return Some(self.known.things.get(last).map_or_else(|| "One you can\u{2019}t see".to_owned(), Thing::listed));
        }
        let words = key_words(unit_of(last).filter(|(_, stem, _)| value.is_number() && !stem.is_empty()).map_or(last, |(_, stem, _)| stem));
        let parent = path.len().checked_sub(2).map(|at| path[at].as_str()).filter(|parent| !OPEN_KEYS.contains(parent) && !is_uuid(parent));
        Some(match parent {
            Some(parent) if singular_of(&key_words(parent)) == singular_of(&words) => upper(&words),
            Some(parent) => upper(&format!("{} {words}", singular_of(&key_words(parent)))),
            None => upper(&words),
        })
    }

    fn scalar(&self, key: &str, value: &Value, schema: Option<&Schema>) -> String {
        match value {
            Value::Null => "None".to_owned(),
            Value::Bool(true) => "Yes".to_owned(),
            Value::Bool(false) => "No".to_owned(),
            Value::Number(n) => {
                let n = n.as_f64().unwrap_or(0.0);
                if key.ends_with("Micros") {
                    return self.known.currency.as_ref().map_or_else(|| format!("{:.2}", n / 1_000_000.0), |currency| display(n.round() as i128, currency));
                }
                let said = js_number(n);
                match unit_of(key) {
                    Some(("Percent", ..)) => format!("{said}%"),
                    None if key == "percent" => format!("{said}%"),
                    Some((unit, _, side)) => time_words(n, unit).map_or(said, |time| format!("{time} {}", side.to_lowercase()).trim_end().to_owned()),
                    None => said,
                }
            }
            Value::String(text) => self.text(key, text, schema),
            other => self.compact(key, other),
        }
    }

    fn text(&self, key: &str, text: &str, schema: Option<&Schema>) -> String {
        if text.trim().is_empty() {
            return "Empty".to_owned();
        }
        if key == "html" {
            return whole_text(text).ok().filter(|said| !said.is_empty()).unwrap_or_else(|| text.to_owned());
        }
        if free_words(key, schema) {
            return self.filled(text);
        }
        let text = own_kind(text).unwrap_or(text);
        if is_uuid(text) {
            if let Some(field) = self.known.fields.get(text) {
                return field.clone().unwrap_or_else(|| "A field you can\u{2019}t see".to_owned());
            }
            return match self.known.things.get(text) {
                Some(thing) => thing.listed(),
                None if self.known.unread.contains(text) => UNREAD.to_owned(),
                None => upper(UNSEEN),
            };
        }
        if let Some(when) = self.reader.instant(text) {
            return when;
        }
        if matches!(key, "field" | "fields" | "dateBy" | "hiddenFields" | "visibleFields")
            && let Some(name) = self.known.fields.get(text)
        {
            return name.clone().unwrap_or_else(|| "A field you can\u{2019}t see".to_owned());
        }
        if matches!(key, "tool" | "tools" | "withoutTools")
            && let Some(tool) = self.reader.tool(text)
        {
            return tool.title.to_owned();
        }
        if let Some(of) = text.strip_prefix("informational:") {
            return format!("Informational: {}", spaced(of));
        }
        if matches!(key, "mode" | "timeZone" | "dateBy")
            && let Some((_, words)) = SCREEN_CHOICES.iter().find(|(choice, _)| *choice == text)
        {
            return (*words).to_owned();
        }
        if choices_of(schema).is_some() || (FIXED_KEYS.contains(&key) && SLUG.is_match(text)) {
            return choice_words(text);
        }
        text.to_owned()
    }

    fn items(&self, key: &str, items: &[Value], between: &str) -> String {
        let most = if items.iter().all(|item| item.as_str().is_some_and(is_uuid)) { NAMES_LISTED } else { items.len() };
        listed(items.iter().map(|item| self.compact(key, item)).collect(), most, between)
    }

    pub(super) fn filled(&self, text: &str) -> String {
        FILL.replace_all(text, |found: &regex::Captures<'_>| {
            let field = &found[1];
            let last = last_word(field);
            let name = FILLS.iter().find(|(key, _)| *key == field).map(|(_, words)| (*words).to_owned());
            format!("[{}]", name.or_else(|| self.known.fields.get(last).cloned().flatten()).unwrap_or_else(|| upper(&spaced(last))))
        })
        .into_owned()
    }

    pub(super) fn clock(&self, time: &str) -> String {
        let parts: Vec<u32> = time.split(':').filter_map(|part| part.parse().ok()).collect();
        match parts.as_slice() {
            [hour, minute, ..] if self.reader.clock != "24h" => format!("{}:{minute:02} {}", (hour + 11) % 12 + 1, if *hour < 12 { "AM" } else { "PM" }),
            _ => time.to_owned(),
        }
    }

    fn week(&self, days: &[Value]) -> String {
        const WEEK: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
        let open = |day: &str| -> String {
            let windows = days.iter().find(|d| d["day"] == day).and_then(|d| d["windows"].as_array()).map_or(&[][..], Vec::as_slice);
            windows.iter().filter_map(|w| Some(format!("{} to {}", self.clock(w["opens"].as_str()?), self.clock(w["closes"].as_str()?)))).collect::<Vec<_>>().join(" and ")
        };
        let mut runs: Vec<(usize, usize, String)> = Vec::new();
        for (n, day) in WEEK.iter().enumerate() {
            let hours = open(day);
            match runs.last_mut() {
                Some((_, last, same)) if *same == hours => *last = n,
                _ => runs.push((n, n, hours)),
            }
        }
        let named = |n: usize| day_name(WEEK[n]);
        let said: Vec<String> = runs.into_iter().filter(|(_, _, hours)| !hours.is_empty()).map(|(from, to, hours)| format!("{} {hours}", if from == to { named(from) } else { format!("{} to {}", named(from), named(to)) })).collect();
        if said.is_empty() { "Closed all week".to_owned() } else { said.join("\n") }
    }

    pub(super) fn and_rest(&self, said: String, map: &Map<String, Value>, told: &[&str]) -> String {
        let rest: Map<String, Value> = map
            .iter()
            .filter(|(key, value)| !told.contains(&key.as_str()) && !value.is_null() && **value != Value::Bool(false) && value.as_object().is_none_or(|map| !map.is_empty()) && value.as_array().is_none_or(|list| !list.is_empty()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if rest.is_empty() { said } else { format!("{said} ({})", self.compact("", &Value::Object(rest))) }
    }

    fn phrase(&self, value: &Value) -> Option<String> {
        if let Some(days) = value.as_array().filter(|days| !days.is_empty() && days.iter().all(|day| holds_only(day, &["day", "windows"]) && day["windows"].is_array())) {
            return Some(self.week(days));
        }
        let map = value.as_object()?;
        if holds_only(value, &["none"]) && value["none"] == true {
            return Some("None".to_owned());
        }
        let text = |key: &str| map.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
        let (said, told): (String, &[&str]) = if let (Some(pick), Some(ids)) = (text("pick"), map.get("resourceIds")) {
            let names = self.compact("resourceIds", ids);
            let any = pick == "one-of" && ids.as_array().is_some_and(|ids| ids.len() > 1);
            (if any { format!("Any one of {names}") } else { names }, &["pick", "resourceIds"])
        } else if let Some(amount) = map.get("amount").filter(|_| map.contains_key("recurring")).and_then(money_text) {
            let every = map["recurring"].get("every").and_then(Value::as_f64).unwrap_or(1.0);
            let said = match map["recurring"].get("interval").and_then(Value::as_str) {
                Some(unit) if every == 1.0 => format!("{amount} every {unit}"),
                Some(unit) => format!("{amount} every {} {unit}s", js_number(every)),
                None => amount,
            };
            (said, &["amount", "recurring"])
        } else if let (Some(channel), Some(body)) = (text("channel"), text("body")) {
            let when = map.get("minutesBefore").and_then(Value::as_f64).and_then(|n| time_words(n, "minutes")).map(|time| format!(", {time} before")).unwrap_or_default();
            let subject = text("subject").map(|subject| format!(" {}", quote(&self.filled(subject)))).unwrap_or_default();
            (format!("{}{when}{subject}: {}", choice_words(channel), quote(&self.filled(body))), &["channel", "body", "subject", "minutesBefore"])
        } else if let Some(path) = text("path").filter(|_| map.contains_key("content") || map.contains_key("contentBase64")) {
            (path.to_owned(), &["path", "content", "contentBase64"])
        } else if let Some(kind) = text("kind").filter(|_| self.name.starts_with("calendars.") && holds_only(value, &["kind", "address", "provider"])) {
            let kind = match kind {
                "address" => "In person",
                "phone" => "Phone call",
                _ => "Video call",
            };
            (text("address").map_or_else(|| kind.to_owned(), |address| format!("{kind}, {address}")), &["kind", "address"])
        } else if self.name.starts_with("workflows.") && text("kind").is_some() && text("id").is_some() {
            (self.step(value), &[])
        } else {
            return None;
        };
        Some(if told.is_empty() { said } else { self.and_rest(said, map, told) })
    }

    pub(super) fn compact(&self, key: &str, value: &Value) -> String {
        if let Some(money) = money_text(value) {
            return value.get("description").map_or(money.clone(), |about| format!("{money}, {}", self.compact("description", about)));
        }
        if let Some(when) = self.reader.local(value, self.known.zone.as_deref()) {
            return when;
        }
        if !self.preview
            && let Some(phrase) = self.phrase(value)
        {
            return phrase;
        }
        match value {
            Value::Array(items) if items.is_empty() => "None".to_owned(),
            Value::Array(items) => self.items(key, items, ", "),
            Value::Object(map) if map.is_empty() => "None".to_owned(),
            Value::Object(map) if self.preview => {
                let mut said: Vec<String> = ["name", "title"].iter().filter_map(|key| map.get(*key)?.as_str()).map(one_line).take(1).collect();
                let kind = map.get("kind").and_then(Value::as_str).map(choice_words);
                for inner in js_keys(map).into_iter().filter(|inner| !["kind", "name", "title", "bindings"].contains(&inner.as_str())) {
                    let value = &map[inner];
                    let ids = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice);
                    let nameless = ids.iter().all(|id| id.as_str().is_some_and(|id| is_uuid(id) && !self.known.things.contains_key(id) && !self.known.fields.contains_key(id)));
                    let words = self.compact(inner, value);
                    if nameless || words == "None" {
                        continue;
                    }
                    said.push(if inner == "items" { words } else { format!("{}: {words}", self.label(std::slice::from_ref(inner), value).unwrap_or_default()) });
                }
                [kind, Some(said.join("; ")).filter(|said| !said.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(": ")
            }
            Value::Object(map) => {
                let mut said: Vec<String> = Vec::new();
                for inner in js_keys(map) {
                    if inner == "id" && map.len() > 1 && map[inner].as_str().is_some_and(|id| !self.known.things.contains_key(id)) {
                        continue;
                    }
                    let words = self.label(std::slice::from_ref(inner), &map[inner]).unwrap_or_default();
                    said.push(format!("{}: {}", words, self.compact(inner, &map[inner])));
                }
                said.join("; ")
            }
            other => self.scalar(key, other, None),
        }
    }

    fn edit_of(path: &[String], key: &str, value: &Value, schema: Option<&Schema>, tool: &Tool) -> Option<Value> {
        let top = path.first()?;
        if path.len() > 2 || path.iter().any(|part| FIXED_KEYS.contains(&part.as_str()) || is_uuid(part)) || tool.input.field(top).is_none() {
            return None;
        }
        let words = free_words(key, schema);
        let kind = match value {
            Value::Bool(_) => "yes-no",
            Value::Number(_) if key.ends_with("Micros") => return None,
            Value::Number(_) => "number",
            Value::String(text) if text == HIDDEN => return None,
            Value::String(text) if key == "html" || text.starts_with("data:") || (!words && is_uuid(text)) => return None,
            Value::String(text) if !words && INSTANT.is_match(text) => "time",
            Value::String(text) if !words && WALL_TIME.is_match(text) => {
                if text.len() == 10 {
                    "date"
                } else {
                    return None;
                }
            }
            Value::String(_) if choices_of(schema).is_some() => {
                let options: Vec<Value> = choices_of(schema)?.into_iter().map(|value| json!({ "label": choice_words(&value), "value": value })).collect();
                return Some(json!({ "path": path, "kind": "choice", "options": options }));
            }
            Value::String(text) if text.len() > 80 || text.contains('\n') || matches!(key, "body" | "text" | "description" | "note" | "message") => "long-text",
            Value::String(_) => "text",
            Value::Array(items) if !items.is_empty() && items.iter().all(|item| item.as_str().is_some_and(|text| !is_uuid(text))) => "list",
            _ if money_text(value).is_some() => "money",
            _ => return None,
        };
        let mut edit = json!({ "path": path, "kind": kind });
        if let Some((unit, ..)) = unit_of(key).filter(|_| kind == "number") {
            edit["unit"] = json!(unit.to_lowercase());
        }
        Some(edit)
    }

    fn details(&self, tool: Option<&Tool>, input: &Value, said: &HashSet<String>) -> Vec<Detail> {
        let mut out = Vec::new();
        self.collect(tool, input, tool.map(|t| base_of(&t.input)).as_ref(), &mut Vec::new(), said, &mut out);
        out
    }

    fn guards_save(&self, key: &str) -> bool {
        match key {
            "expectedVersion" | "expectedRevision" => true,
            "position" => self.name.ends_with(".create"),
            "version" | "revision" => self.name.ends_with(".update") || self.name.ends_with(".move"),
            _ => false,
        }
    }

    fn collect(&self, tool: Option<&Tool>, value: &Value, schema: Option<&Schema>, path: &mut Vec<String>, said: &HashSet<String>, out: &mut Vec<Detail>) {
        let Value::Object(map) = value else { return };
        let order: Vec<String> = schema.and_then(|schema| Some(schema.shape()?.iter().map(|(key, _)| key.clone()).collect())).unwrap_or_default();
        let mut keys = js_keys(map);
        let place = |key: &str| order.iter().position(|known| known == key).unwrap_or(usize::MAX);
        keys.sort_by_key(|key| if *key == "subject" { (place("subject").min(place("body")), 0) } else { (place(key), 1) });
        for key in keys {
            let value = &map[key];
            let kind_of_record = path.is_empty() && key == "kind" && value.as_str().is_some_and(|kind| self.known.things.values().any(|t| t.is_record && t.word.eq_ignore_ascii_case(kind)));
            let told = said.contains(&path.iter().chain([key]).map(String::as_str).collect::<Vec<_>>().join("."));
            if (path.is_empty() && self.guards_save(key)) || kind_of_record || told {
                continue;
            }
            let inner = schema_in(schema, key);
            path.push(key.clone());
            if self.changes_nothing(path, value, schema) {
                path.pop();
                continue;
            }
            let phrase = if self.preview { None } else { self.phrase(value) };
            let nested = phrase.is_none() && value.as_object().is_some_and(|map| !map.is_empty()) && money_text(value).is_none() && self.reader.local(value, None).is_none();
            if nested && path.len() < 3 {
                self.collect(tool, value, inner.as_ref(), path, said, out);
            } else {
                let shown = match value {
                    _ if phrase.is_some() => phrase.unwrap_or_default(),
                    Value::Array(items) if !scalars(value) => self.items(key, items, "\n"),
                    Value::Array(_) | Value::Object(_) => self.compact(key, value),
                    _ => self.scalar(key, value, inner.as_ref()),
                };
                let edit = tool.and_then(|tool| Self::edit_of(path, key, value, inner.as_ref(), tool));
                let label = match (key.as_str(), value.as_str().and_then(|id| self.known.things.get(id))) {
                    _ if self.screen(path).is_some() => self.label(path, value).unwrap_or_default(),
                    ("id" | "recordId", Some(thing)) => upper(&thing.word),
                    ("id", None) if path.len() == 1 => upper(&spaced(&singular_of(self.name.rsplit('.').skip(1).find(|part| *part != "versions").unwrap_or("item")))),
                    _ => self.label(path, value).unwrap_or_default(),
                };
                out.push(Detail { label, value: shown, edit });
            }
            path.pop();
        }
    }
}

fn placed(title: &str, thing: &Thing, kind: Option<&str>) -> Option<String> {
    let name = thing.after_noun()?;
    let mut words = vec![thing.word.clone()];
    let mut rest = thing.word.as_str();
    while let Some((_, shorter)) = rest.split_once(' ') {
        words.push(shorter.to_owned());
        rest = shorter;
    }
    if thing.is_record {
        words.push("record".to_owned());
    } else if thing.is_person {
        words.push("user".to_owned());
    }
    let same = kind.is_none_or(|kind| words.iter().any(|word| kebab(word) == kind));
    for word in words {
        let found = re(&format!(r"(?i)\b(?:an?|the) ((?:[a-z]+ )?)({})(['\u{{2019}}]s)?\b", regex::escape(&word))).captures_iter(title).find(|c| c.get(0).is_some_and(|m| title[..m.start()].rfind('\u{201c}') <= title[..m.start()].rfind('\u{201d}'))).map(|c| {
            let whole = c.get(0).map_or(0..0, |m| m.range());
            let noun = if word == "record" { upper(&thing.word) } else { c[2].to_owned() };
            (whole, c[1].to_owned(), noun, c.get(3).is_some())
        });
        if let Some((range, before, noun, owns)) = found.filter(|(_, before, noun, _)| same || kind == Some(kebab(&format!("{before}{noun}")).as_str())) {
            let said = if let (true, Some(name)) = (owns, thing.quoted()) { format!("{name}\u{2019}s") } else if owns { return None } else { format!("the {before}{noun} {name}") };
            return Some(format!("{}{said}{}", &title[..range.start], &title[range.end..]));
        }
    }
    None
}

fn bulk_words(action: &Value, count: usize, things: &[&Thing], workflow: Option<String>) -> Option<String> {
    let word = things.first().map_or("Record".to_owned(), |thing| upper(&thing.word));
    let who = match things {
        [one] if count == 1 => format!("the {word} {}", one.after_noun().unwrap_or_else(|| UNSEEN.to_owned())),
        _ => format!("{count} {}", if count == 1 { word } else { plural_of(&word) }),
    };
    Some(match action.get("type").and_then(Value::as_str)? {
        "delete" => format!("Delete {who}"),
        "tags.add" => format!("Tag {who}"),
        "tags.remove" => format!("Untag {who}"),
        "update" => format!("Change {who}"),
        "enrol" => format!("Enrol {who} in {}", workflow.map_or("a workflow".to_owned(), |name| format!("the workflow {name}"))),
        "send" => format!("Send {} to {who}", if action.get("channel").and_then(Value::as_str) == Some("email") { "an email" } else { "an SMS" }),
        "review-request" => format!("Ask {who} for a review"),
        _ => return None,
    })
}

fn message_title(input: &Value) -> &'static str {
    match input.get("channel").and_then(Value::as_str) {
        Some("sms") => "Send an SMS",
        Some("email") => "Send an email",
        Some("whatsapp") => "Send a WhatsApp message",
        _ => UNTYPED_MESSAGE,
    }
}

fn button_of(title: &str, amount: Option<&str>) -> String {
    let verb = title.split(' ').next().unwrap_or_default();
    match (verb, amount) {
        ("Top", Some(amount)) => format!("Top up {amount}"),
        ("Set", _) if title.starts_with("Set up ") => "Set up".to_owned(),
        (verb, Some(amount)) if MONEY_VERBS.contains(&verb) => format!("{verb} {amount}"),
        ("Edit" | "Correct" | "Update", _) => "Save changes".to_owned(),
        (verb, _) if PLAIN_VERBS.contains(&verb) => verb.to_owned(),
        _ => "Approve".to_owned(),
    }
}

struct Sentence {
    text: String,
    title: String,
    said: HashSet<String>,
    money: Option<String>,
}

fn sentence(tool: Option<&Tool>, name: &str, input: &Value, known: &Described, reader: &Reader, amount: Option<&str>) -> Sentence {
    let things = &known.things;
    let mut said: HashSet<String> = HashSet::new();
    let mut title = tool.map_or_else(|| upper(&spaced(name)), |tool| tool.title.to_owned());
    let empty = Map::new();
    let map = input.as_object().unwrap_or(&empty);
    let ids_of = |value: Option<&Value>| -> Vec<String> { value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };

    if let (Some(action), Some(chosen)) = (map.get("action"), map.get("selection").and_then(|s| s.get("ids"))) {
        let ids = ids_of(Some(chosen));
        let of: Vec<&Thing> = ids.iter().filter_map(|id| things.get(id)).collect();
        let workflow = action.get("workflowId").and_then(Value::as_str).and_then(|id| things.get(id)).and_then(Thing::quoted);
        if let Some(text) = bulk_words(action, ids.len(), &of, workflow) {
            if ids.len() == 1 && of.first().is_some_and(|thing| thing.known()) {
                said.insert("selection.ids".to_owned());
            }
            said.insert("action.type".to_owned());
            return Sentence { title: text.clone(), text, said, money: None };
        }
    }
    match name {
        "conversations.send" => {
            title = message_title(input).to_owned();
            if title != UNTYPED_MESSAGE {
                said.insert("channel".to_owned());
            }
        }
        "calendars.bookings.create" => title = "Book an appointment".to_owned(),
        "payments.cards.charge" => title = "Charge".to_owned(),
        "sites.projects.publish" => title = "Publish a Site".to_owned(),
        _ => {}
    }
    let mut text = title.clone();
    let verb = title.split(' ').next().unwrap_or_default().to_owned();
    let sum = amount.filter(|_| verb == "Refund").map(str::to_owned);
    let money = sum.or_else(|| map.get("amount").and_then(money_text)).or_else(|| amount.filter(|_| MONEY_VERBS.contains(&verb.as_str())).map(str::to_owned));
    if let Some(money) = &money {
        if verb == "Charge" {
            text = format!("Charge {money}");
        } else if verb == "Refund" {
            text = title.replacen("Refund ", &format!("Refund {money} of "), 1);
        }
    }
    let own_name = ["name", "title", "subject"].iter().find_map(|key| map.get(*key).and_then(Value::as_str).filter(|t| !t.trim().is_empty() && !is_uuid(t)));
    let creates = tool.is_some_and(|t| t.permission.action == RoleAction::Create);
    let makes = name.strip_suffix(".create").map(|family| kebab(&singular_of(family.rsplit('.').next().unwrap_or(family))));
    let mut unplaced: Vec<(String, Vec<String>)> = Vec::new();
    let mut person_said = false;
    let mut listed_one = false;
    let mut keys: Vec<&String> = js_keys(map);
    let order: Vec<String> = tool.and_then(|tool| Some(base_of(&tool.input).shape()?.iter().map(|(key, _)| key.clone()).collect())).unwrap_or_default();
    keys.sort_by_key(|key| (!ACTED_ON.contains(&key.as_str()), order.iter().position(|known| known == *key).unwrap_or(usize::MAX)));
    for key in keys {
        let value = &map[key];
        let ids: Vec<String> = match value {
            Value::String(id) if is_uuid(id) => vec![id.clone()],
            Value::Array(_) => ids_of(Some(value)).into_iter().filter(|id| is_uuid(id)).collect(),
            _ => continue,
        };
        if ids.is_empty() {
            continue;
        }
        if let [id] = ids.as_slice()
            && let Some(thing) = things.get(id)
            && makes.as_deref() != Some(kebab(&thing.word).as_str())
            && let Some(better) = placed(&text, thing, (!ACTED_ON.contains(&key.as_str())).then(|| kind_of(key)).as_deref())
        {
            text = better;
            person_said |= thing.is_person || thing.person.is_some();
            listed_one = true;
            if ACTED_ON.contains(&key.as_str()) || spaced(without_id(key)) == thing.word {
                said.insert(key.clone());
            }
        } else {
            unplaced.push((key.clone(), ids));
        }
    }
    for (key, ids) in unplaced {
        let of: Vec<&Thing> = ids.iter().filter_map(|id| things.get(id)).filter(|t| t.known()).collect();
        if of.is_empty() || !(ACTED_ON.contains(&key.as_str()) || key == "conversationId" || key == "paymentMethodId") {
            continue;
        }
        let person = |thing: &Thing| -> Option<String> { if thing.is_person { thing.as_person() } else { thing.person.clone().filter(|_| key == "conversationId" || key == "paymentMethodId") } };
        let people: Vec<String> = of.iter().filter_map(|t| person(t)).collect();
        if !person_said && people.len() == of.len() && of.iter().all(|t| t.is_record || t.person.is_some()) {
            let to = if matches!(verb.as_str(), "Send" | "Text" | "Email" | "Charge" | "Reply" | "Forward") { "to" } else { "for" };
            let more = ids.len() - of.len();
            let mut names = people;
            names.extend((0..more).map(|_| UNSEEN.to_owned()));
            text = format!("{text} {to} {}", listed(names, NAMES_SAID, ", "));
            person_said = true;
            if ids.len() <= NAMES_SAID && of.iter().all(|t| t.is_person) {
                said.insert(key);
            }
        } else if !listed_one && !(creates && own_name.is_some()) {
            let mut names: Vec<String> = of.iter().map(|t| t.quoted().unwrap_or_else(|| if t.nameless { UNNAMED.to_owned() } else { t.listed() })).collect();
            names.extend((0..ids.len() - of.len()).map(|_| UNSEEN.to_owned()));
            text = format!("{text}: {}", listed(names, NAMES_SAID, ", "));
            listed_one = true;
            if ids.len() <= NAMES_SAID {
                said.insert(key);
            }
        }
    }
    if !person_said
        && let Some(name) = map.get("person").and_then(name_in)
    {
        text = format!("{text} for {}", quote(&name));
    }
    if map.get("publish") == Some(&Value::Bool(true)) {
        said.insert("publish".to_owned());
        if map.keys().all(|key| key == "id" || key == "publish") {
            text = format!("Publish{}", &text[verb.len()..]);
            title = "Publish".to_owned();
        } else {
            text.push_str(" and publish it");
        }
    }
    if !listed_one && !person_said && tool.is_some_and(|t| t.name.ends_with(".create") || t.name.ends_with(".upload") || matches!(t.permission.action, RoleAction::Create | RoleAction::Send))
        && let Some(own) = own_name
    {
        text = format!("{text}: {}", quote(&one_line(own)));
    }
    if let Some(money) = money.as_ref().filter(|money| !outside_quotes(&text).contains(money.as_str())) {
        text = format!("{text}, {money}");
    }
    let when = TIME_KEYS.iter().find_map(|key| {
        reader.instant(map.get(*key)?.as_str()?)
    });
    if let Some(when) = when.or_else(|| reader.local(map.get("local")?, known.zone.as_deref())) {
        text = format!("{text}, {when}");
    }
    Sentence { text, title, said, money }
}

fn built_in(name: &str, input: &Value) -> Option<&'static str> {
    ["from", "definition"].into_iter().find(|key| name.starts_with("workflows.") && input[*key]["steps"].is_array())
}

async fn words_for(reader: &mut Reader, action: &Value) -> Result<Value, Error> {
    let name = action.get("tool").and_then(Value::as_str).unwrap_or_default().to_owned();
    let tool = reader.tool(&name).cloned();
    let given = action.get("input").cloned().unwrap_or(Value::Null);
    let input = hide_sign_ins_in(&tool.as_ref().map_or_else(|| given.clone(), |tool| without_typed_secrets(&tool.input, &given)));
    let brief = action.get("brief") == Some(&Value::Bool(true));
    let hidden = action.get("hidden") == Some(&Value::Bool(true));
    let would = match reader.tool(&format!("{name}.preview")).cloned() {
        Some(preview) if !brief && !hidden && input.is_object() && preview.action_class == ActionClass::Read && preview.spends.is_none() => reader.call(preview.name, given.clone()).await?.as_ref().map(hide_sign_ins_in),
        _ => None,
    };
    let told = match tool.as_ref().and_then(|tool| tool.sentence.clone()) {
        Some(says) if !hidden && input.is_object() => says(given.clone(), reader.ctx.clone()).await?,
        _ => None,
    };
    let saved = match (input.get("previewId").and_then(Value::as_str), name.rsplit_once('.')) {
        (Some(id), Some((family, _))) if !hidden => reader.call(&format!("{family}.previews.get"), json!({ "id": id })).await?,
        _ => None,
    };
    let would = match would.or_else(|| saved.clone()) {
        None if name == "payments.estimates.create" && !hidden && input.is_object() && input["expiresOn"].is_null() => reader.estimate_expiry().await?,
        would => would,
    };
    let drawn = match input.get("id") {
        Some(id) if name == "workflows.publish" && !hidden => reader.call("workflows.get", json!({ "id": id })).await?,
        _ => None,
    };
    let mut known = {
        let mut inputs = vec![&input];
        inputs.extend(&would);
        inputs.extend(drawn.as_ref().and_then(|workflow| workflow.get("draft")));
        reader.describe(&name, &inputs, if brief { READS_BRIEF } else { READS_EACH }).await?
    };
    let refund = if name == "payments.refunds.create" && !hidden && input["paymentId"].is_string() {
        let asked: Map<String, Value> = ["amount", "items", "left"].iter().filter_map(|key| Some(((*key).to_owned(), input.get(*key)?.clone()))).collect();
        reader.call("payments.payments.get", json!({ "id": input["paymentId"], "refund": asked })).await?
    } else {
        None
    };
    let amount = refund.as_ref().and_then(|payment| money_text(&payment["refundSum"]));
    let amount = amount.or_else(|| action.get("amount").filter(|a| a.get("amountMicros").and_then(Value::as_f64).is_some_and(|n| n > 0.0)).and_then(money_text));
    let mut own = sentence(tool.as_deref(), &name, &input, &known, reader, amount.as_deref());
    if let Some(asked) = action.get("asked").and_then(|asked| asked.get("action")).and_then(Value::as_str) {
        let names: Vec<String> = action["asked"]["names"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| quote(&one_line(name))).collect();
        own.title = asked.to_owned();
        own.text = if names.is_empty() { asked.to_owned() } else { format!("{asked}: {}", names.join(", ")) };
        own.said.extend(["selection", "action.type"].map(str::to_owned));
    }
    if refund.is_some() {
        own.said.insert("left".to_owned());
    }
    if saved.is_some() {
        own.said.insert("previewId".to_owned());
    }
    if input["hours"]["timeZone"].is_string() && input["hours"]["timeZone"] == input["timeZone"] {
        own.said.insert("hours.timeZone".to_owned());
    }
    if let Some(told) = told {
        if told.split(' ').next().is_some_and(|verb| PLAIN_VERBS.contains(&verb)) {
            own.title.clone_from(&told);
        }
        own.text = told;
        own.said.extend(input.as_object().into_iter().flat_map(Map::keys).cloned());
    }
    let built = built_in(&name, &input).map(|key| (key, &input[key])).or_else(|| Some(("draft", drawn.as_ref()?.get("draft")?)));
    let mut kinds = Value::Null;
    if let Some((_, definition)) = built {
        let asked: Vec<&Value> = definition["triggers"].as_array().into_iter().flatten().map(|trigger| &trigger["kind"]).collect();
        if !asked.is_empty() {
            kinds = reader.call("workflows.triggers.list", json!({ "kinds": asked })).await?.unwrap_or_default();
        }
        let facts = kinds["triggers"].as_array().into_iter().flatten().filter_map(|kind| kind["facts"].as_array()).flatten();
        known.in_millionths = facts.filter(|fact| fact["type"] == "money").filter_map(|fact| fact["name"].as_str()).map(str::to_owned).collect();
    }
    let teller = Teller { reader, name: &name, known: &known, preview: false };
    let mut flow = Vec::new();
    if let Some((key, definition)) = built {
        flow = teller.workflow(definition, &kinds);
        own.said.extend(["format", "triggers", "steps"].map(|part| format!("{key}.{part}")));
    }
    let mut details = teller.details(tool.as_deref(), &input, &own.said);
    details.extend(flow);
    for detail in &mut details {
        detail.edit = detail.edit.take().filter(|edit| edit["path"][0].as_str().is_some_and(|top| given.get(top) == input.get(top)));
    }
    if let Some(would) = &would {
        let shown: HashSet<(String, String)> = details.iter().map(|d| (d.label.clone(), d.value.clone())).collect();
        let repeated: HashSet<String> = would["results"].as_array().filter(|results| !results.is_empty()).map(|_| "kinds".to_owned()).into_iter().collect();
        details.extend(Teller { preview: true, ..teller }.details(None, would, &repeated).into_iter().filter(|d| d.value != "None" && !shown.contains(&(d.label.clone(), d.value.clone()))));
    }
    if let Some(used) = input.get("id").and_then(Value::as_str).and_then(|id| known.things.get(id)?.used.clone()) {
        details.push(Detail { label: "Used on".to_owned(), value: used, edit: None });
    }
    if let Some(account) = input.get("paymentId").and_then(Value::as_str).and_then(|id| known.things.get(id)?.account.clone()) {
        details.push(Detail { label: "Payment account".to_owned(), value: account, edit: None });
    }
    let mut notes: Vec<&str> = Vec::new();
    let cancelled_later = name.strip_suffix(".create").is_some_and(|family| reader.tool(&format!("{family}.cancel")).is_some());
    if !cancelled_later && tool.as_ref().is_some_and(|t| t.action_class == ActionClass::Irreversible) {
        notes.push(FINAL);
    }
    notes.extend(match name.as_str() {
        "live-ai-agents.voice.set" if ["on", "recording", "transcripts"].iter().any(|key| input[*key] == true) => Some(NOTICE),
        "live-ai-agents.outbound.start" if input["channel"] == "call" => Some(NOTICE),
        "rebilling.set" if input["rebill"] == true => Some(WALLET_PAYS),
        "rebilling.clear" => Some(WALLET_MAY_PAY),
        _ => None,
    });
    if hidden {
        notes.push(PARTLY_HIDDEN);
    }
    Ok(json!({
        "key": action.get("key"),
        "summary": own.text,
        "button": button_of(&own.title, own.money.as_deref()),
        "note": if notes.is_empty() { Value::Null } else { json!(notes.join(" ")) },
        "details": details.into_iter().map(Detail::out).collect::<Vec<_>>(),
    }))
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tools = platform_of(&ctx)?.catalogue();
    let user = acting_user(&ctx.tenant).unwrap_or_default();
    let mut readers: HashMap<Option<String>, Reader> = HashMap::new();
    let mut out = Vec::new();
    for action in input.get("actions").and_then(Value::as_array).into_iter().flatten() {
        let mut sub = ctx.tenant.sub_account_id.clone().or_else(|| action.get("subAccountId").and_then(Value::as_str).map(str::to_owned));
        if sub.is_none()
            && let Some(from) = action["input"]["fromSubAccountId"].as_str()
            && ctx.services.reaches(from).await?
        {
            sub = Some(from.to_owned());
        }
        if !readers.contains_key(&sub) {
            let mut there = ctx.clone();
            if let Some(sub) = sub.as_ref().filter(|_| ctx.tenant.sub_account_id.is_none()) {
                there.visibility = ctx.services.visibility_in(sub).await?;
            }
            let db = db_of(&ctx)?;
            let zone = time_zone_for(db, &ctx.tenant.account_id, &user, sub.as_deref()).await?;
            let clock = clock_for(db, &ctx.tenant.account_id, &user, sub.as_deref()).await?.as_str().to_owned();
            let place = sub.clone().map(|sub| Place::new(sub, ctx.tenant.account_id.clone()));
            readers.insert(sub.clone(), Reader { ctx: there, place, tools: tools.clone(), zone, clock, read: HashMap::new() });
        }
        if let Some(reader) = readers.get_mut(&sub) {
            out.push(words_for(reader, action).await?);
        }
    }
    Ok(json!({ "described": out }))
}

pub fn tools() -> Vec<Tool> {
    vec![platform_tool(Tool {
        name: "approvals.describe",
        title: "Say what an action would do",
        description: "Says in words what each action given (a tool and its exact input) would do, to whom and for how much, as you see it: Records and other things by the names they have now, times in your time zone, amounts in their currency, what its button says, and which details a person may edit. It runs none of them. What you may not see is not named.",
        input: z::object([(
            "actions",
            z::array(json_param(z::object([
                ("key", z::string()),
                ("tool", z::string()),
                ("input", z::unknown()),
                ("subAccountId", id().nullable().optional()),
                ("amount", z::unknown().optional()),
                ("asked", z::object([("action", z::string()), ("names", z::array(z::string()))]).nullable().optional()),
                ("hidden", z::boolean().optional()),
                ("brief", z::boolean().optional().describe("Leaves out what the action's own preview would add.")),
            ])))
            .min(1)
            .max(100),
        )]),
        output: z::object([(
            "described",
            z::array(z::object([
                ("key", z::string()),
                ("summary", z::string()),
                ("button", z::string()),
                ("note", z::string().nullable()),
                ("details", details_schema()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant],
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        exposure: Exposure::Unlisted { reason: "Part of the Approvals list and the assistant's preview cards." },
        calls: Some(Calls::Any),
        examples: vec![json!({ "actions": [{ "key": "one", "tool": "contacts.delete", "input": { "id": crate::util::EXAMPLE_ID } }] })],
        handler: handler(describe),
        ..defaults()
    })]
}
