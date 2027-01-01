// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use madops_base::bearer::hide_secrets;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify, stringify_pretty};
use madops_base::record::csv::{csv_bytes, csv_cell, header_csv};
use madops_base::record::kinds::record_names;
use madops_base::record::{db_of, invalid, rows};
use madops_base::seams::copying::{ProtectedSetup, SetupCaller, SetupError, SetupKind, caller_in, refusal_of, setup_kinds};
use madops_base::seams::declared::records::{FilePlace, FileReads, require_file_reads};
use madops_base::shared::money_text::written_micros;
use madops_base::tool::Tool;
use madops_base::z::{Def, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::store::{PlatformObject, keep_progress, save};
use crate::util::platform_of;

pub const DAY: i64 = 86_400_000;
const STEP_TIME: Duration = Duration::from_secs(5);
const STEP_BYTES: usize = 16 << 20;
const PART_BYTES: usize = 1 << 20;
const FILE_BYTES: usize = 256 << 20;
const PAGE: i64 = 100;

#[derive(Clone, Copy)]
enum Of {
    Contacts,
    Conversations,
    CustomObjects,
    Forms,
}

#[derive(Clone, Copy)]
struct List {
    file: &'static str,
    tool: &'static str,
    key: &'static str,
    ask: &'static str,
    kind: &'static str,
    of: Option<Of>,
}

const fn list(file: &'static str, tool: &'static str, key: &'static str) -> List {
    List { file, tool, key, ask: "{}", kind: "", of: None }
}

static LISTS: [List; 29] = [
    List { kind: "contact", ..list("Records/Contacts", "contacts.list", "contacts") },
    List { kind: "company", ..list("Records/Companies", "companies.list", "companies") },
    List { kind: "opportunity", ..list("Records/Opportunities", "opportunities.list", "opportunities") },
    List { of: Some(Of::CustomObjects), ..list("Records/Custom objects", "custom-objects.records.list", "records") },
    List { kind: "task", ..list("Records/Tasks", "tasks.list", "tasks") },
    List { kind: "project", ..list("Records/Projects", "projects.list", "projects") },
    list("Records/Appointments", "calendars.bookings.list", "bookings"),
    list("Records/Waiting lists", "calendars.waitlist.list", "waiting"),
    List { of: Some(Of::Contacts), ..list("Records/Consent", "consent.list", "entries") },
    List { of: Some(Of::Forms), ..list("Records/Form submissions", "sites.submissions.list", "submissions") },
    list("Records/Reviews", "reviews.list", "reviews"),
    list("Records/Members", "memberships.members.list", "members"),
    list("Records/Visits left", "memberships.visits.list", "balances"),
    list("Records/Affiliates", "affiliates.list", "affiliates"),
    list("Conversations/Conversations", "conversations.list", "conversations"),
    List { ask: r#"{"sort":"oldest"}"#, of: Some(Of::Conversations), ..list("Conversations/Messages", "conversations.messages.list", "messages") },
    List { kind: "ticket", ..list("Conversations/Tickets", "tickets.list", "tickets") },
    list("Conversations/Calls", "calls.list", "calls"),
    list("Payments/Invoices", "payments.invoices.list", "invoices"),
    list("Payments/Orders", "payments.orders.list", "orders"),
    list("Payments/Transactions", "payments.transactions.list", "transactions"),
    list("Payments/Subscriptions", "payments.subscriptions.list", "subscriptions"),
    list("Payments/Documents", "payments.documents.list", "documents"),
    list("Payments/Coupons", "payments.coupons.list", "coupons"),
    list("Payments/Gift cards", "payments.gift-cards.list", "giftCards"),
    list("Payments/Abandoned checkouts", "payments.checkouts.list", "checkouts"),
    list("Settings/Users", "users.list", "users"),
    list("Settings/Phone numbers", "phone-numbers.list", "numbers"),
    list("Settings/Sending domains", "email-domains.list", "domains"),
];

static IMPORTED: List = List { of: Some(Of::Contacts), ..list("Conversations/Imported messages", "conversations.messages.list", "messages") };

static ACCOUNT_LISTS: [List; 5] = [
    list("Sub-accounts", "clients.list", "clients"),
    list("Users", "users.list", "users"),
    list("Roles", "roles.list", "roles"),
    list("Client plans", "client-plans.list", "plans"),
    list("Snapshots", "snapshots.list", "snapshots"),
];

static SETTINGS: [(&str, &str); 9] = [
    ("Business profile", "clients.get"),
    ("Business hours", "settings.business-hours.get"),
    ("Contacts", "contacts.settings.get"),
    ("Opportunities", "opportunities.settings.get"),
    ("Payments", "payments.settings.get"),
    ("Phone", "phone-settings.get"),
    ("Consent", "consent-settings.get"),
    ("Email replies", "email-reply-settings.get"),
    ("Portal", "memberships.portal.get"),
];

const NEVER_INCLUDED: [&str; 2] = ["Anything in the trash: restore it first to include it.", "Passwords, keys and tokens, and other people's private mailboxes."];

enum Section {
    List(&'static List),
    Notes,
    Files,
    Settings,
    Setup(Arc<dyn SetupKind>),
}

fn section(inside: bool, at: usize) -> Option<Section> {
    if !inside {
        return ACCOUNT_LISTS.get(at).map(Section::List);
    }
    if let Some(list) = LISTS.get(at) {
        return Some(Section::List(list));
    }
    match at - LISTS.len() {
        0 => Some(Section::Notes),
        1 => Some(Section::Files),
        2 => Some(Section::Settings),
        n => {
            let kinds = setup_kinds();
            if n - 3 == kinds.len() { Some(Section::List(&IMPORTED)) } else { kinds.get(n - 3).cloned().map(Section::Setup) }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Place {
    id: Option<String>,
    folder: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Item {
    id: String,
    name: String,
    kind: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Open {
    entry: i64,
    parts: i64,
    name: String,
    number: i64,
    bytes: usize,
    fields: Vec<String>,
    #[serde(skip)]
    held: Vec<u8>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Walk {
    places: VecDeque<Place>,
    section: usize,
    items: Option<VecDeque<Item>>,
    more_items: Option<String>,
    cursor: Option<String>,
    open: Option<Open>,
    entries: i64,
    parts: i64,
    left_out: Vec<String>,
}

fn safe(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { ' ' } else { c }).collect();
    let short: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    let short = short.trim_matches(['.', ' ']);
    if short.is_empty() { "Untitled".into() } else { short.to_owned() }
}

fn named_once(items: impl IntoIterator<Item = Item>) -> VecDeque<Item> {
    let mut taken = HashSet::new();
    items
        .into_iter()
        .map(|mut item| {
            let name = safe(&item.name);
            item.name = std::iter::once(name.clone()).chain((2..).map(|times| format!("{name} ({times})"))).find(|name| taken.insert(name.to_lowercase())).unwrap_or(name);
            item
        })
        .collect()
}

fn end_of(id: &str) -> &str {
    &id[id.len().saturating_sub(8)..]
}

fn file_name(name: &str, id: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, kind)) if !stem.is_empty() && kind.len() <= 8 => format!("{} {}.{}", safe(stem), end_of(id), safe(kind)),
        _ => format!("{} {}", safe(name), end_of(id)),
    }
}

fn bare(schema: &Schema) -> &Schema {
    match &schema.0.def {
        Def::Optional(s) | Def::Nullable(s) | Def::Default(s, _) | Def::Prefault(s, _) | Def::Catch(s, _) | Def::NonOptional(s) | Def::Readonly(s) | Def::Pipe(_, s) => bare(s),
        Def::Lazy(lazy) => bare(lazy.inner()),
        _ => schema,
    }
}

fn columns(schema: &Schema, at: &[String], out: &mut Vec<Vec<String>>) {
    match bare(schema).shape() {
        Some(shape) if !shape.is_empty() && at.len() < 3 => {
            for (key, inner) in shape {
                columns(inner, &[at, &[key.clone()]].concat(), out);
            }
        }
        _ => out.push(at.to_vec()),
    }
}

fn columns_of(tool: &Tool, list: &List, fields: &[String]) -> Result<Vec<Vec<String>>, Error> {
    let item = match bare(&tool.output).field(list.key).map(|s| &bare(s).0.def) {
        Some(Def::Array(item)) => item,
        _ => return Err(Error::other(format!("{} answers no list called {}", list.tool, list.key))),
    };
    let mut plain = Vec::new();
    columns(item, &[], &mut plain);
    plain.retain(|path| list.tool != "conversations.messages.list" || path != &["imported"]);
    let known: HashSet<String> = plain.iter().map(|path| path.join(".")).collect();
    Ok(plain
        .into_iter()
        .flat_map(|path| {
            if path == ["fields"] && !fields.is_empty() {
                return fields.iter().filter(|key| !known.contains(*key)).map(|key| vec!["fields".to_owned(), key.clone()]).collect();
            }
            vec![path]
        })
        .collect())
}

fn header_of(path: &[String]) -> String {
    let named = match path {
        [first, rest @ ..] if first == "fields" && !rest.is_empty() => rest,
        [rest @ .., last] if last == "amountMicros" && !rest.is_empty() => rest,
        all => all,
    };
    named.join(".")
}

fn money(value: &Value) -> Option<String> {
    let currency = value.get("currency")?.as_str()?;
    Some(format!("{} {currency}", written_micros(value.get("amountMicros")?.as_f64()? as i64, currency)))
}

fn cell(value: &Value) -> String {
    match value {
        Value::Array(items) => items.iter().map(|item| item.get("name").or_else(|| item.get("value")).filter(|named| named.is_string()).map_or_else(|| cell(item), csv_cell)).collect::<Vec<_>>().join("; "),
        Value::Object(_) => money(value).unwrap_or_else(|| stringify(value)),
        _ => csv_cell(value),
    }
}

fn cell_at(row: &Value, path: &[String]) -> String {
    let (last, before) = path.split_last().map_or(("", path), |(last, before)| (last.as_str(), before));
    let mut within = row;
    for key in before {
        within = within.get(key).unwrap_or(&Value::Null);
    }
    match (last, within.get(last)) {
        (_, None) => String::new(),
        ("amountMicros", Some(Value::Number(n))) => written_micros(n.as_f64().unwrap_or(0.0) as i64, within.get("currency").and_then(Value::as_str).unwrap_or("USD")),
        (_, Some(value)) => cell(value),
    }
}

fn whole(input: &Schema) -> Map<String, Value> {
    let fields = bare(input).shape().into_iter().flatten();
    fields
        .filter_map(|(key, schema)| match &bare(schema).0.def {
            _ if key.starts_with("include") || key == "removed" => Some((key.clone(), json!(true))),
            Def::Enum(options) if key == "filter" && options.iter().any(|option| option == "all") => Some((key.clone(), json!("all"))),
            _ => None,
        })
        .collect()
}

fn unavailable(error: &SetupError) -> bool {
    matches!(error, SetupError::Failed(failed) if matches!(failed.error.code, ErrorCode::UnknownTool | ErrorCode::Forbidden | ErrorCode::NotFound))
}

fn cursor_of(page: &Value) -> Option<String> {
    page.get("cursor").and_then(Value::as_str).map(str::to_owned)
}

fn items_of(page: &Value, key: &str, name: &str) -> Vec<Item> {
    let text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    page.get(key).and_then(Value::as_array).into_iter().flatten().map(|row| Item { id: text(row, "id"), name: text(row, name), kind: text(row, "kind") }).collect()
}

struct Exporter<'a> {
    ctx: &'a Ctx,
    db: &'a Db,
    tools: HashMap<String, Arc<Tool>>,
    files: Arc<dyn FileReads>,
    export_id: String,
    walk: Walk,
    written: usize,
}

impl Exporter<'_> {
    async fn add(&mut self, entry: i64, position: i64, place: Option<&str>, name: &str, content: Option<&[u8]>, storage_key: Option<&str>) -> Result<(), Error> {
        let content = content.map(|text| hide_secrets(&String::from_utf8_lossy(text)).into_bytes());
        self.written += content.as_ref().map_or(0, Vec::len) + 256;
        self.walk.parts += 1;
        self.db
            .execute(
                "INSERT INTO data_export_parts (account_id, export_id, entry, position, sub_account_id, name, content, storage_key) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[
                    Param::from(self.ctx.tenant.account_id.as_str()),
                    Param::from(self.export_id.as_str()),
                    Param::from(entry),
                    Param::from(position),
                    place.map_or(Param::Null, Param::from),
                    Param::from(name),
                    content.as_deref().map_or(Param::Null, Param::bytea),
                    storage_key.map_or(Param::Null, Param::from),
                ],
            )
            .await?;
        Ok(())
    }

    async fn whole(&mut self, place: Option<&str>, name: &str, content: Option<&[u8]>, storage_key: Option<&str>) -> Result<(), Error> {
        self.walk.entries += 1;
        self.add(self.walk.entries, 1, place, name, content, storage_key).await
    }

    async fn flush(&mut self, place: Option<&str>) -> Result<(), Error> {
        let Some(open) = self.walk.open.as_mut().filter(|open| !open.held.is_empty()) else { return Ok(()) };
        open.parts += 1;
        let (entry, position, held) = (open.entry, open.parts, std::mem::take(&mut open.held));
        let name = if open.number > 1 { format!("{} {}.csv", open.name, open.number) } else { format!("{}.csv", open.name) };
        self.add(entry, position, place, &name, Some(&held), None).await
    }

    async fn close(&mut self, place: Option<&str>) -> Result<(), Error> {
        self.flush(place).await?;
        self.walk.open = None;
        Ok(())
    }

    async fn write(&mut self, place: Option<&str>, name: &str, fields: &[String], header: &[String], rows: &[Vec<String>]) -> Result<(), Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let number = self.walk.open.as_ref().filter(|open| open.name == name).map_or(1, |open| open.number + i64::from(open.bytes > FILE_BYTES));
        if self.walk.open.as_ref().is_none_or(|open| open.name != name || open.number != number) {
            self.close(place).await?;
            self.walk.entries += 1;
            self.walk.open = Some(Open { entry: self.walk.entries, parts: 0, name: name.to_owned(), number, bytes: 0, fields: fields.to_vec(), held: header_csv(header).into_bytes() });
        }
        let Some(open) = self.walk.open.as_mut() else { return Ok(()) };
        let bytes = csv_bytes(rows);
        open.bytes += bytes.len();
        open.held.extend(bytes);
        if open.held.len() > PART_BYTES {
            self.flush(place).await?;
        }
        Ok(())
    }

    fn leave_out(&mut self, folder: &str, what: &str, why: &str) {
        let line = format!("{folder}{what}: {why}");
        if self.walk.left_out.len() < 1000 && !self.walk.left_out.contains(&line) {
            self.walk.left_out.push(line);
        }
    }

    async fn places(&mut self) -> Result<VecDeque<Place>, Error> {
        let inside = self.ctx.tenant.sub_account_id.clone();
        if inside.is_some() {
            return Ok(VecDeque::from([Place { id: inside, folder: String::new() }]));
        }
        let found = rows(self.db, "SELECT id, name, deleted_at FROM sub_accounts WHERE id = ANY (tenancy.sub_account_ids()) ORDER BY created_at, id", &[]).await?;
        for gone in found.iter().filter(|row| row.ms("deleted_at").is_some()) {
            self.leave_out("", &gone.string("name"), "it is in the trash. Restore it first to include it");
        }
        let named = named_once(found.iter().filter(|row| row.ms("deleted_at").is_none()).map(|row| Item { id: row.string("id"), name: row.string("name"), kind: String::new() }));
        let mut places = VecDeque::from([Place { id: None, folder: String::new() }]);
        places.extend(named.into_iter().map(|item| Place { id: Some(item.id), folder: format!("{}/", item.name) }));
        Ok(places)
    }

    async fn turn(&mut self) -> Result<bool, Error> {
        let Some(place) = self.walk.places.front().cloned() else { return Ok(false) };
        if let Some(id) = place.id.as_deref().filter(|_| !place.folder.is_empty())
            && self.gone(id, &place.folder).await?
        {
            self.leave_out("", place.folder.trim_end_matches('/'), "it was deleted while this export was being made, so not all of it is here");
            self.walk = Walk { places: std::mem::take(&mut self.walk.places), entries: self.walk.entries, parts: self.walk.parts, left_out: std::mem::take(&mut self.walk.left_out), ..Walk::default() };
            self.walk.places.pop_front();
            return Ok(true);
        }
        let more = match section(place.id.is_some(), self.walk.section) {
            None => {
                self.walk = Walk { section: 0, items: None, more_items: None, cursor: None, ..std::mem::take(&mut self.walk) };
                self.walk.places.pop_front();
                return Ok(true);
            }
            Some(Section::List(list)) => self.list(&place, list).await?,
            Some(Section::Notes) => self.notes(&place).await?,
            Some(Section::Files) => self.originals(&place).await?,
            Some(Section::Settings) => self.settings(&place).await?,
            Some(Section::Setup(kind)) => self.setup(&place, kind).await?,
        };
        if !more {
            self.close(place.id.as_deref()).await?;
            self.walk.section += 1;
            self.walk.items = None;
            self.walk.more_items = None;
            self.walk.cursor = None;
        }
        Ok(true)
    }

    async fn gone(&self, id: &str, folder: &str) -> Result<bool, Error> {
        let found = rows(self.db, "SELECT deleted_at FROM sub_accounts WHERE id = $1 AND id = ANY (tenancy.sub_account_ids())", &[Param::from(id)]).await?;
        match found.first() {
            Some(row) => Ok(row.ms("deleted_at").is_some()),
            None => Err(invalid("id", format!("{} left this Account while the export was being made. Start it again.", folder.trim_end_matches('/'))).into()),
        }
    }

    fn caller(&self, place: &Place) -> Reader<'_> {
        match &place.id {
            Some(id) => Reader::In(caller_in(self.ctx, id, false)),
            None => Reader::Here(self.ctx),
        }
    }

    async fn next_items(&self, place: &Place, of: Of) -> Result<(VecDeque<Item>, Option<String>), SetupError> {
        let caller = self.caller(place);
        match of {
            Of::Forms => {
                let Reader::In(caller) = &caller else { return Ok(Default::default()) };
                let Some(forms) = setup_kinds().into_iter().find(|kind| kind.kind() == "form") else { return Ok(Default::default()) };
                Ok((named_once(forms.list(caller).await?.into_iter().map(|l| Item { id: l.id, name: l.name, kind: String::new() })), None))
            }
            Of::CustomObjects => Ok((named_once(items_of(&caller.read("custom-objects.list", json!({})).await?, "objects", "plural")), None)),
            Of::Contacts | Of::Conversations => {
                let (tool, key) = if matches!(of, Of::Contacts) { ("contacts.list", "contacts") } else { ("conversations.list", "conversations") };
                let mut ask = self.tools.get(tool).map(|tool| whole(&tool.input)).unwrap_or_default();
                ask.insert("limit".into(), json!(PAGE));
                if let Some(cursor) = &self.walk.more_items {
                    ask.insert("cursor".into(), json!(cursor));
                }
                let page = caller.read(tool, Value::Object(ask)).await?;
                Ok((items_of(&page, key, "id").into(), cursor_of(&page)))
            }
        }
    }

    async fn list(&mut self, place: &Place, list: &List) -> Result<bool, Error> {
        let what = list.file.rsplit('/').next().unwrap_or(list.file);
        let tool = self.tools.get(list.tool).cloned();
        let Some(tool) = tool else {
            self.leave_out(&place.folder, what, "not available here");
            return Ok(false);
        };
        let mut ask = whole(&tool.input);
        ask.extend(serde_json::from_str::<Map<String, Value>>(list.ask).unwrap_or_default());
        let mut file = format!("{}{}", place.folder, list.file);
        let mut kind = list.kind.to_owned();
        if let Some(of) = list.of {
            if self.walk.items.as_ref().is_none_or(VecDeque::is_empty) {
                if self.walk.items.is_some() && self.walk.more_items.is_none() {
                    return Ok(false);
                }
                match self.next_items(place, of).await {
                    Ok((items, more)) => {
                        let done = items.is_empty() && more.is_none();
                        self.walk.items = Some(items);
                        self.walk.more_items = more;
                        return Ok(!done);
                    }
                    Err(error) => return self.skipped(place, what, error),
                }
            }
            let Some(item) = self.walk.items.as_ref().and_then(|items| items.front()).cloned() else { return Ok(false) };
            let param = match of {
                Of::Contacts => "contactId",
                Of::Conversations => "conversationId",
                Of::CustomObjects => "objectId",
                Of::Forms => "formId",
            };
            ask.insert(param.into(), json!(item.id));
            if !matches!(of, Of::Contacts | Of::Conversations) {
                file = format!("{file}/{}", item.name);
                kind = item.kind;
            }
        }
        let limited = bare(&tool.input).field("limit").is_some();
        if limited {
            ask.insert("limit".into(), json!(PAGE));
        }
        if let Some(cursor) = &self.walk.cursor {
            ask.insert("cursor".into(), json!(cursor));
        }
        let page = match self.caller(place).read(list.tool, Value::Object(ask)).await {
            Ok(page) => page,
            Err(error) => {
                self.skipped(place, what, error)?;
                self.walk.cursor = None;
                return Ok(self.walk.items.as_mut().and_then(VecDeque::pop_front).is_some());
            }
        };
        let found = page.get(list.key).and_then(Value::as_array).cloned().unwrap_or_default();
        if !found.is_empty() {
            let fields = match &self.walk.open {
                Some(open) if open.name == file => open.fields.clone(),
                _ if kind.is_empty() => Vec::new(),
                _ => self.field_keys(place, &kind).await?,
            };
            let columns = columns_of(&tool, list, &fields)?;
            let header: Vec<String> = columns.iter().map(|path| header_of(path)).collect();
            let rows: Vec<Vec<String>> = found.iter().map(|row| columns.iter().map(|path| cell_at(row, path)).collect()).collect();
            self.write(place.id.as_deref(), &file, &fields, &header, &rows).await?;
        }
        self.walk.cursor = cursor_of(&page);
        if self.walk.cursor.is_some() {
            return Ok(true);
        }
        if let Some(items) = self.walk.items.as_mut() {
            items.pop_front();
            return Ok(true);
        }
        Ok(false)
    }

    fn skipped(&mut self, place: &Place, what: &str, error: SetupError) -> Result<bool, Error> {
        if !unavailable(&error) {
            return Err(refusal_of(&error).into());
        }
        self.leave_out(&place.folder, what, &refusal_of(&error).message);
        Ok(false)
    }

    async fn field_keys(&self, place: &Place, kind: &str) -> Result<Vec<String>, Error> {
        match self.caller(place).read("custom-fields.list", json!({ "kind": kind })).await {
            Ok(page) => Ok(page.get("fields").and_then(Value::as_array).into_iter().flatten().filter_map(|field| field.get("key").and_then(Value::as_str)).map(str::to_owned).collect()),
            Err(error) => Err(refusal_of(&error).into()),
        }
    }

    fn after(&self) -> Param {
        Param::from(self.walk.cursor.as_deref().unwrap_or("00000000-0000-0000-0000-000000000000"))
    }

    async fn notes(&mut self, place: &Place) -> Result<bool, Error> {
        let Some(sub) = place.id.as_deref() else { return Ok(false) };
        let found = rows(
            self.db,
            "SELECT n.id, n.body, n.created_at, n.created_by_kind, n.created_by_id,
                    ARRAY(SELECT r.record_id::text FROM record_note_records r WHERE r.sub_account_id = n.sub_account_id AND r.account_id = n.account_id AND r.note_id = n.id) AS about
               FROM record_notes n WHERE n.sub_account_id = $1 AND n.account_id = $2 AND n.deleted_at IS NULL AND n.id > $3 ORDER BY n.id LIMIT 200",
            &[Param::from(sub), Param::from(self.ctx.tenant.account_id.as_str()), self.after()],
        )
        .await?;
        let about = |row: &madops_base::db::Row| -> Vec<String> { row.value("about").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
        let names = record_names(self.db, sub, &found.iter().flat_map(about).collect::<Vec<_>>(), None).await?;
        let header = ["id", "recordIds", "records", "body", "createdAt", "createdByKind", "createdById"].map(str::to_owned);
        let lines: Vec<Vec<String>> = found
            .iter()
            .map(|row| {
                let ids = about(row);
                let called: Vec<String> = ids.iter().filter_map(|id| names.get(id).cloned()).collect();
                vec![row.string("id"), ids.join("; "), called.join("; "), row.string("body"), row.ms("created_at").map(iso_ms).unwrap_or_default(), row.string("created_by_kind"), row.string("created_by_id")]
            })
            .collect();
        self.write(Some(sub), &format!("{}Records/Notes", place.folder), &[], &header, &lines).await?;
        self.walk.cursor = found.last().map(|row| row.string("id"));
        Ok(found.len() == 200)
    }

    async fn originals(&mut self, place: &Place) -> Result<bool, Error> {
        let Some(sub) = place.id.as_deref() else { return Ok(false) };
        let account = self.ctx.tenant.account_id.clone();
        let found = rows(
            self.db,
            r"SELECT * FROM (
                SELECT f.id, f.name, f.content_type, f.size, f.storage_key, f.created_at, f.record_id AS about, '' AS owner
                  FROM record_files f JOIN records r ON r.sub_account_id = f.sub_account_id AND r.account_id = f.account_id AND r.id = f.record_id AND r.deleted_at IS NULL
                 WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL AND f.id > $3
                UNION ALL
                SELECT o.id, o.name, o.content_type, o.size, o.storage_key, o.created_at, o.owner_id, o.owner_kind
                  FROM owned_files o
                 WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.deleted_at IS NULL AND o.id > $3 AND o.owner_kind !~ '-(export|import|variant)$') x
              ORDER BY x.id LIMIT 50",
            &[Param::from(sub), Param::from(account.as_str()), self.after()],
        )
        .await?;
        let names = record_names(self.db, sub, &found.iter().filter(|row| row.string("owner").is_empty()).map(|row| row.string("about")).collect::<Vec<_>>(), None).await?;
        let header = ["id", "file", "name", "contentType", "size", "recordId", "record", "createdAt"].map(str::to_owned);
        for row in &found {
            let (id, name, owner, about, key) = (row.string("id"), row.string("name"), row.string("owner"), row.string("about"), row.string("storage_key"));
            let (tool, ask) = if owner == "media-file" { ("media.files.get", json!({ "id": about })) } else { ("records.files.link", json!({ "fileId": id })) };
            match self.caller(place).read(tool, ask).await {
                Ok(_) => {}
                Err(error) if unavailable(&error) => continue,
                Err(error) => return Err(refusal_of(&error).into()),
            }
            let record = names.get(&about).cloned().unwrap_or_default();
            let folder = match owner.as_str() {
                "" => format!("Files/{}", safe(&record)),
                "phone-call-recording" | "imported-call" => "Recordings".to_owned(),
                "media-file" => "Files/Media library".to_owned(),
                other => format!("Files/{}", words(other)),
            };
            let path = format!("{folder}/{}", file_name(&name, &id));
            if self.files.size(&FilePlace { account_id: account.clone(), sub_account_id: sub.to_owned() }, &key).await?.is_none() {
                self.leave_out(&place.folder, &path, "the file itself is missing");
                continue;
            }
            self.whole(Some(sub), &format!("{}{path}", place.folder), None, Some(&key)).await?;
            let record_id = if owner.is_empty() { about } else { String::new() };
            let line = vec![id, path, name, row.string("content_type"), row.string("size"), record_id, record, row.ms("created_at").map(iso_ms).unwrap_or_default()];
            self.write(Some(sub), &format!("{}Files", place.folder), &[], &header, &[line]).await?;
        }
        self.walk.cursor = found.last().map(|row| row.string("id"));
        Ok(found.len() == 50)
    }

    async fn settings(&mut self, place: &Place) -> Result<bool, Error> {
        for (name, tool) in SETTINGS {
            let ask = if tool == "clients.get" { json!({ "id": place.id }) } else { json!({}) };
            match self.caller(place).read(tool, ask).await {
                Ok(found) => self.whole(place.id.as_deref(), &format!("{}Settings/{name}.json", place.folder), Some(stringify_pretty(&found).as_bytes()), None).await?,
                Err(error) => {
                    self.skipped(place, name, error)?;
                }
            }
        }
        Ok(false)
    }

    async fn setup(&mut self, place: &Place, kind: Arc<dyn SetupKind>) -> Result<bool, Error> {
        let Reader::In(caller) = self.caller(place) else { return Ok(false) };
        let sub = caller.sub_account_id.clone();
        let label = words(kind.label());
        let label = if label.ends_with('s') { label } else { format!("{label}s") };
        let Some(items) = self.walk.items.as_mut() else {
            let listed = match kind.list(&caller).await {
                Ok(listed) => listed,
                Err(error) => return self.skipped(place, &label, error),
            };
            let kept = match platform_of(self.ctx)?.seams.find::<dyn ProtectedSetup>() {
                Some(protected) => protected.placed(&self.ctx.tenant.account_id, &sub).await?,
                None => HashSet::new(),
            };
            let (shown, held): (Vec<_>, Vec<_>) = listed.into_iter().partition(|item| !kept.contains(&item.id));
            for item in held {
                self.leave_out(&place.folder, &format!("{label}/{}", item.name), "it came from a Snapshot whose owner protects it");
            }
            self.walk.items = Some(named_once(shown.into_iter().map(|item| Item { id: item.id, name: item.name, kind: String::new() })));
            return Ok(true);
        };
        let Some(item) = items.pop_front() else { return Ok(false) };
        let mut found = match kind.export(&caller, &item.id).await {
            Ok(found) => found,
            Err(error) if unavailable(&error) => return Ok(true),
            Err(error) => return Err(refusal_of(&error).into()),
        };
        let folder = if matches!(kind.kind(), "workflow" | "site" | "form") { label } else { format!("Settings/{label}") };
        let base = format!("{}{folder}/{}", place.folder, item.name);
        if let Some(Value::Object(pages)) = found.definition.get_mut("site").and_then(|site| site.get_mut("files")).map(Value::take) {
            for (path, text) in &pages {
                let path = path.split('/').filter(|part| !matches!(*part, "" | "." | "..")).map(safe).collect::<Vec<_>>().join("/");
                self.whole(Some(&sub), &format!("{base}/{path}"), Some(text.as_str().unwrap_or("").as_bytes()), None).await?;
            }
        }
        let text = stringify_pretty(&json!({ "name": found.name, "definition": found.definition }));
        self.whole(Some(&sub), &format!("{base}.json"), Some(text.as_bytes()), None).await?;
        Ok(true)
    }
}

fn words(text: &str) -> String {
    let spaced = text.replace('-', " ");
    let mut letters = spaced.chars();
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

enum Reader<'a> {
    In(SetupCaller),
    Here(&'a Ctx),
}

impl Reader<'_> {
    async fn read(&self, tool: &str, ask: Value) -> Result<Value, SetupError> {
        match self {
            Self::In(caller) => caller.call_value(tool, ask, None).await,
            Self::Here(ctx) => madops_base::seams::copying::caller_here(ctx).call_value(tool, ask, None).await,
        }
    }
}

pub async fn step(ctx: &Ctx, export: &PlatformObject) -> Result<PlatformObject, Error> {
    let platform = platform_of(ctx)?;
    let mut data = export.data_map();
    let walk = data.remove("walk").map(serde_json::from_value).transpose().map_err(|e| Error::other(format!("export {} holds no place to go on from: {e}", export.id)))?;
    let mut exporter = Exporter {
        ctx,
        db: db_of(ctx)?,
        tools: platform.catalogue().iter().map(|tool| (tool.name.to_owned(), tool.clone())).collect(),
        files: require_file_reads(&platform.seams)?,
        export_id: export.id.clone(),
        walk: walk.unwrap_or_default(),
        written: 0,
    };
    if data.get("step").is_none() {
        exporter.walk.places = exporter.places().await?;
    }
    let started = Instant::now();
    let mut more = true;
    while more && started.elapsed() < STEP_TIME && exporter.written < STEP_BYTES {
        more = exporter.turn().await?;
    }
    if more {
        let place = exporter.walk.places.front().and_then(|place| place.id.clone());
        exporter.flush(place.as_deref()).await?;
        data.insert("step".into(), json!(data.get("step").and_then(Value::as_i64).unwrap_or(0) + 1));
        data.insert("walk".into(), serde_json::to_value(&exporter.walk).map_err(|e| Error::other(e.to_string()))?);
        return keep_progress(ctx, export, Value::Object(data)).await;
    }
    let text = [NEVER_INCLUDED.map(str::to_owned).as_slice(), &exporter.walk.left_out].concat().join("\r\n") + "\r\n";
    exporter.whole(ctx.tenant.sub_account_id.as_deref(), "Not included.txt", Some(text.as_bytes()), None).await?;
    data.insert("partsMade".into(), json!(exporter.walk.parts));
    let until = ctx.now() + DAY;
    data.insert("status".into(), json!("ready"));
    data.insert("expiresAt".into(), json!(iso_ms(until)));
    let done = save(ctx, &without_walk(export), Value::Object(data)).await?;
    tell(ctx, &done, "data-export.ready", "Your data export is ready", "Download it within 24 hours.");
    Ok(done)
}

fn without_walk(export: &PlatformObject) -> PlatformObject {
    let mut data = export.data_map();
    data.remove("walk");
    PlatformObject { data: Value::Object(data), ..export.clone() }
}

pub async fn stop(ctx: &Ctx, export: &PlatformObject, reason: &str) -> Result<PlatformObject, Error> {
    let mut data = export.data_map();
    data.remove("walk");
    data.insert("status".into(), json!("failed"));
    data.insert("error".into(), json!(reason));
    let failed = save(ctx, &without_walk(export), Value::Object(data)).await?;
    tell(ctx, &failed, "data-export.failed", "Your data export stopped", reason);
    Ok(failed)
}

fn tell(ctx: &Ctx, export: &PlatformObject, kind: &str, title: &str, body: &str) {
    let mut data = Map::new();
    data.insert("exportId".into(), json!(export.id));
    data.insert("notify".into(), json!({ "userIds": [export.text("requestedBy")], "kind": kind, "title": title, "body": body }));
    let mut event = BusinessEventInput::new(kind, data);
    event.record_kind = Some(super::privacy::EXPORT.into());
    event.record_id = Some(export.id.clone());
    ctx.activity.event(event);
}

pub fn status_of(export: &PlatformObject, now: i64) -> &str {
    match export.text("status") {
        Some("ready") if export.text("expiresAt").and_then(date_parse).is_some_and(|until| now <= until) => "ready",
        Some(status @ ("running" | "failed")) => status,
        _ => "expired",
    }
}
