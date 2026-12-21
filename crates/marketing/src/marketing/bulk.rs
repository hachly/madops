// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::record::csv::{parse_csv, plain_cell, to_csv};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, scheduled_by, schedule_event, take_due};
use madops_base::shared::wall_clock;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::marketing::common::{
    CAMPAIGN, NOTE_CHARACTERS, SCHEDULE_TOOL, SocialNets, TAG_CHARACTERS, check_post, comment_takers, first_characters, instant, media_item, networks_of, posts_actions, stored_media, zone_here,
};
use crate::marketing::post_values::{PostValues, checked_as_sent, filled_post, post_values, with_value_names};
use crate::marketing::posts::{outside_agent_rule, queue_post, resolve_media};
use crate::objects::{ObjectKind, Remove, Row, Sends, change_row, field, id_of, insert_row, iso_or_null, js_space, load_row, log_change, number, obj, principal_of, row_of, rows_of, same_stored, str_list, text};
use crate::providers::Net;

fn queue_going(row: &Row) -> bool {
    field(row, "deleted_at").is_null() && field(row, "active").as_bool() == Some(true)
}

fn queue_ask(row: &Row) -> (SensitiveKind, String) {
    (SensitiveKind::BulkSend, format!("Changing the queue \"{}\", which publishes a post at each of its slots on its own, needs a person's approval.", text(field(row, "name"))))
}

pub static QUEUE: ObjectKind = ObjectKind {
    stamped: true,
    json_arrays: &["slots", "posts"],
    sends: Some(Sends { going: queue_going, carries: &["account_ids", "slots", "time_zone", "posts", "recycle"], ask: queue_ask }),
    ..ObjectKind::new(
        "social-queue",
        "social_queues",
        &["name", "account_ids", "slots", "time_zone", "posts", "recycle", "next_index", "active", "next_at", "scheduled_by", "deleted_at"],
        Remove::Trash,
    )
};

pub const QUEUE_TOOL: &str = "social.queues.run";
const MAX_ROWS: usize = 1_000;

fn queue_key(id: &str) -> String {
    format!("{QUEUE_TOOL}:{id}")
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn js_trim(s: &str) -> String {
    madops_base::z::js_trim(s).to_owned()
}

struct Accounts {
    all: Vec<Row>,
    by_id: HashMap<String, Row>,
    by_name: HashMap<String, Vec<Row>>,
}

impl Accounts {
    fn matches(&self, key: &str) -> Vec<Row> {
        let k = js_trim(key).to_lowercase();
        if let Some(exact) = self.by_id.get(&k) {
            return vec![exact.clone()];
        }
        self.by_name.get(&k).cloned().unwrap_or_default()
    }
}

async fn accounts_by_key(db: &Db, place: &Place) -> Result<Accounts, Error> {
    let all = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected' ORDER BY connected_at, id", &place_params(place)).await?);
    let mut by_id = HashMap::new();
    let mut by_name: HashMap<String, Vec<Row>> = HashMap::new();
    for account in &all {
        by_id.insert(id_of(account), account.clone());
        by_name.entry(js_trim(&text(field(account, "name"))).to_lowercase()).or_default().push(account.clone());
    }
    Ok(Accounts { all, by_id, by_name })
}

const FIELDS: [&str; 8] = ["text", "at", "media", "accounts", "link", "firstComment", "tags", "notes"];

fn column_names(field: &str) -> &'static [&'static str] {
    match field {
        "text" => &["text", "post", "message", "content", "caption", "body"],
        "at" => &["at", "time", "date", "when", "scheduled", "scheduled at", "schedule", "publish at", "date and time"],
        "media" => &["media", "image", "images", "video", "media url", "media urls", "image url", "video url"],
        "accounts" => &["account", "accounts", "channel", "channels", "page", "pages", "social account", "social accounts"],
        "link" => &["link", "url"],
        "firstComment" => &["first comment", "firstcomment", "comment"],
        "tags" => &["tags", "tag"],
        _ => &["notes", "note", "internal notes"],
    }
}

#[derive(Clone)]
enum NetworkField {
    Text,
    Media,
    FirstComment,
    Setting(Value),
}

impl NetworkField {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text, Self::Text) | (Self::Media, Self::Media) | (Self::FirstComment, Self::FirstComment) => true,
            (Self::Setting(a), Self::Setting(b)) => a.get("key") == b.get("key"),
            _ => false,
        }
    }

    fn words(&self) -> String {
        match self {
            Self::Setting(s) => text(s.get("label").unwrap_or(&Value::Null)),
            Self::FirstComment => "first comment".into(),
            Self::Text => "text".into(),
            Self::Media => "media".into(),
        }
    }
}

struct NetworkColumn {
    at: usize,
    header: String,
    network: Net,
    field: NetworkField,
}

fn fold(words: &str) -> String {
    js_trim(&crate::objects::js_collapse(&words.to_lowercase())).to_owned()
}

fn settings_of(network: &Net) -> Vec<Value> {
    network.fact("settings").as_array().cloned().unwrap_or_default()
}

fn network_column(header: &str, all: &[Net]) -> Option<(Net, NetworkField)> {
    let h = fold(header);
    let mut names: Vec<(Net, String)> = Vec::new();
    for network in all {
        let mut seen: Vec<String> = Vec::new();
        for name in [fold(&network.name()), fold(&network.label())] {
            if !seen.contains(&name) {
                seen.push(name.clone());
                names.push((network.clone(), name));
            }
        }
    }
    names.sort_by_key(|(_, name)| std::cmp::Reverse(name.encode_utf16().count()));
    for (network, name) in names {
        let Some(after) = h.strip_prefix(name.as_str()) else { continue };
        let gap: usize = after.chars().take_while(|c| js_space(*c) || matches!(c, ':' | '.' | '_' | '/' | '-')).map(char::len_utf8).sum();
        if gap == 0 {
            continue;
        }
        let rest = &after[gap..];
        if rest.is_empty() {
            continue;
        }
        if column_names("text").contains(&rest) {
            return Some((network, NetworkField::Text));
        }
        if column_names("media").contains(&rest) {
            return Some((network, NetworkField::Media));
        }
        if column_names("firstComment").contains(&rest) {
            return Some((network, NetworkField::FirstComment));
        }
        if let Some(setting) = settings_of(&network).into_iter().find(|s| fold(&text(s.get("key").unwrap_or(&Value::Null))) == rest || fold(&text(s.get("label").unwrap_or(&Value::Null))) == rest) {
            return Some((network, NetworkField::Setting(setting)));
        }
    }
    None
}

static YES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(yes|y|true|on|1)$").expect("a fixed pattern"));
static NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(no|n|false|off|0)$").expect("a fixed pattern"));
static OFFSET_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]+)?)?(Z|[+-][0-9]{2}:?[0-9]{2})$").expect("a fixed pattern"));
static LOCAL_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[ T]([0-9]{1,2}):([0-9]{2})(?::[0-9]{2})?$").expect("a fixed pattern"));
static VIDEO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(mp4|mov|m4v|webm|avi)(\?|#|$)").expect("a fixed pattern"));
static HTTP_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://").expect("a fixed pattern"));

fn setting_value(setting: &Value, cell: &str) -> Result<Value, String> {
    match setting.get("kind").and_then(Value::as_str) {
        Some("switch") => {
            if YES.is_match(cell) {
                Ok(json!(true))
            } else if NO.is_match(cell) {
                Ok(json!(false))
            } else {
                Err(format!("write yes or no, not \"{cell}\""))
            }
        }
        Some("choice") => {
            let choices = setting.get("choices").and_then(Value::as_array).cloned().unwrap_or_default();
            let found = choices.iter().find(|c| fold(&text(c.get("value").unwrap_or(&Value::Null))) == fold(cell) || fold(&text(c.get("label").unwrap_or(&Value::Null))) == fold(cell));
            match found {
                Some(c) => Ok(c.get("value").cloned().unwrap_or(Value::Null)),
                None => Err(format!("\"{cell}\" is not one of {}", choices.iter().map(|c| text(c.get("label").unwrap_or(&Value::Null))).collect::<Vec<_>>().join(", "))),
            }
        }
        _ => Ok(json!(cell)),
    }
}

fn time_of(cell: &str, zone: &str) -> Option<i64> {
    let t = js_trim(cell);
    if OFFSET_TIME.is_match(&t) {
        return madops_base::js::date_parse(&t);
    }
    let m = LOCAL_TIME.captures(&t)?;
    let hours: i64 = m.get(2)?.as_str().parse().ok()?;
    let minutes_text = m.get(3)?.as_str();
    let minutes: i64 = minutes_text.parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let date = wall_clock::local_date(m.get(1)?.as_str()).ok()?;
    Some(wall_clock::instant_at(date.as_str(), &format!("{hours:02}:{minutes_text}"), zone))
}

fn https_address(u: &str) -> bool {
    u.strip_prefix("https://").is_some_and(|rest| !rest.is_empty() && !rest.chars().any(js_space))
}

fn split_on(cell: &str, extra: &[char]) -> Vec<String> {
    cell.split(|c: char| js_space(c) || extra.contains(&c)).filter(|u| !u.is_empty()).map(str::to_owned).collect()
}

fn media_of(cell: &str) -> (Vec<Value>, Vec<String>) {
    let parts = split_on(cell, &[';', '|', ',']);
    let media = parts
        .iter()
        .filter(|u| https_address(u))
        .map(|url| json!({ "fileId": null, "url": url, "kind": if VIDEO.is_match(url) { "video" } else { "image" }, "seconds": null, "bytes": null, "name": "" }))
        .collect();
    let not_addresses = parts.iter().filter(|u| !https_address(u)).cloned().collect();
    (media, not_addresses)
}

fn entries_of(cell: &str) -> Vec<String> {
    if cell.is_empty() {
        return Vec::new();
    }
    cell.split([';', '|']).map(js_trim).filter(|k| !k.is_empty()).collect()
}

pub async fn plan_queue(db: &Db, row: &Row, now_ms: i64) -> Result<(), Error> {
    let at = field(row, "next_at").as_str().and_then(madops_base::js::date_parse);
    match at {
        Some(at) if field(row, "active").as_bool() == Some(true) && field(row, "deleted_at").is_null() => {
            schedule_event(
                db,
                &ScheduledEventInput {
                    data: Some(obj(vec![("queueId", json!(id_of(row)))])),
                    now: Some(now_ms),
                    tool: Some(QUEUE_TOOL.into()),
                    ..ScheduledEventInput::new(queue_key(&id_of(row)), "social.queues.slot-due", at)
                },
            )
            .await
        }
        _ => cancel_events(db, &queue_key(&id_of(row))).await.map(|_| ()),
    }
}

struct Planned {
    n: usize,
    at: i64,
    accounts: Vec<Row>,
    content: Value,
    tags: Vec<String>,
    notes: String,
}

fn cell_of(row: &[String], at: Option<usize>) -> String {
    match at {
        None => String::new(),
        Some(at) => js_trim(&plain_cell(row.get(at).map_or("", String::as_str))),
    }
}

async fn posts_import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let preview = input.get("preview").and_then(Value::as_bool) == Some(true);
    let Some(table) = parse_csv(text(&input["csv"]).as_bytes(), false).filter(|t| !t.is_empty()) else { return Err(invalid("csv", "That is not a CSV file.").into()) };
    let header = table[0].clone();
    let body = &table[1..];
    if body.len() > MAX_ROWS {
        return Err(invalid("csv", format!("A file holds at most {MAX_ROWS} posts; this one has {}. Split it.", body.len())).into());
    }
    let names: Vec<String> = header.iter().map(|h| js_trim(h).to_lowercase()).collect();
    let mut col: HashMap<&str, Option<usize>> = HashMap::new();
    for f in FIELDS {
        let at = match input.get("columns").and_then(|c| c.get(f)).and_then(Value::as_str) {
            Some(chosen) => match names.iter().position(|n| *n == js_trim(chosen).to_lowercase()) {
                Some(at) => Some(at),
                None => return Err(invalid(format!("columns.{f}"), format!("The file has no column \"{chosen}\". Its columns: {}.", header.join(", "))).into()),
            },
            None => names.iter().position(|n| column_names(f).contains(&n.as_str())),
        };
        col.insert(f, at);
    }
    let c = |f: &str| col.get(f).copied().flatten();
    if c("at").is_none() {
        return Err(invalid("columns.at", format!("Say which column holds each post's time (columns.at). The file's columns: {}.", header.join(", "))).into());
    }
    let taken: Vec<usize> = FIELDS.iter().filter_map(|f| c(f)).collect();
    let data_columns: Vec<usize> = (0..header.len()).filter(|at| taken.contains(at) || names[*at] != "reason").collect();
    let all_nets = nets.all().await?;
    let mut own: Vec<NetworkColumn> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    for &at in &data_columns {
        let name = header.get(at).cloned().unwrap_or_default();
        if taken.contains(&at) || js_trim(&name).is_empty() {
            continue;
        }
        let Some((network, f)) = network_column(&name, &all_nets) else {
            ignored.push(name);
            continue;
        };
        if let Some(twin) = own.iter().find(|c| c.network.name() == network.name() && c.field.same(&f)) {
            return Err(invalid("csv", format!("The columns \"{}\" and \"{name}\" both hold {}'s {}; keep one.", twin.header, network.label(), f.words())).into());
        }
        own.push(NetworkColumn { at, header: name, network, field: f });
    }
    if c("text").is_none() && c("media").is_none() && !own.iter().any(|c| matches!(c.field, NetworkField::Text | NetworkField::Media)) {
        return Err(invalid("columns.text", format!("Say which column holds each post's text (columns.text) or media. The file's columns: {}.", header.join(", "))).into());
    }
    let zone = zone_here(&ctx).await?;
    let accounts = accounts_by_key(db, &place).await?;
    let mut defaults: Vec<Row> = Vec::new();
    for id in input.get("accountIds").and_then(Value::as_array).cloned().unwrap_or_default() {
        match accounts.by_id.get(&text(&id).to_lowercase()) {
            Some(a) => defaults.push(a.clone()),
            None => return Err(not_found().into()),
        }
    }
    let now_ms = ctx.now();
    let mut results: Vec<Value> = Vec::new();
    let mut rejected_rows: Vec<Vec<Value>> = Vec::new();
    let mut planned: Vec<Planned> = Vec::new();
    let mut values: Option<PostValues> = None;
    for (i, row) in body.iter().enumerate() {
        let n = i + 2;
        if data_columns.iter().all(|at| js_trim(row.get(*at).map_or("", String::as_str)).is_empty()) {
            continue;
        }
        let words = first_characters(&cell_of(row, c("text")), 140);
        let reject = |reason: String, goes_to: &[String], results: &mut Vec<Value>, rejected_rows: &mut Vec<Vec<Value>>| {
            results.push(json!({ "row": n, "status": "rejected", "postId": null, "at": null, "reason": reason, "accountIds": goes_to, "words": words, "tailored": [] }));
            let mut line: Vec<Value> = data_columns.iter().map(|at| json!(row.get(*at).cloned().unwrap_or_default())).collect();
            line.push(json!(reason));
            rejected_rows.push(line);
        };
        let named: Vec<(String, Vec<Row>)> = entries_of(&cell_of(row, c("accounts"))).into_iter().map(|name| { let m = accounts.matches(&name); (name, m) }).collect();
        let unknown: Vec<&(String, Vec<Row>)> = named.iter().filter(|k| k.1.is_empty()).collect();
        let ambiguous = named.iter().find(|k| k.1.len() > 1);
        let chosen: Vec<Row> = if named.is_empty() { defaults.clone() } else { named.iter().filter(|k| k.1.len() == 1).flat_map(|k| k.1.clone()).collect() };
        let mut unique: Vec<Row> = Vec::new();
        for a in chosen {
            if !unique.iter().any(|u| id_of(u) == id_of(&a)) {
                unique.push(a);
            }
        }
        let goes_to: Vec<String> = unique.iter().map(id_of).collect();
        let at_cell = cell_of(row, c("at"));
        let Some(when) = time_of(&at_cell, &zone) else {
            reject(format!("\"{at_cell}\" is not a time we can read; write 2027-01-18 09:00, or a time with its offset."), &goes_to, &mut results, &mut rejected_rows);
            continue;
        };
        if when < now_ms - 60_000 {
            reject(format!("{at_cell} has passed; choose a later time."), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        if !unknown.is_empty() {
            reject(format!("No social account here is named {}.", unknown.iter().map(|k| format!("\"{}\"", k.0)).collect::<Vec<_>>().join(", ")), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        if let Some((name, matches)) = ambiguous {
            let choices = matches.iter().map(|a| format!("{} ({})", text(field(a, "network")), id_of(a))).collect::<Vec<_>>().join(", ");
            reject(format!("Several social accounts here are named \"{name}\". Use the id of each account this post should go to: {choices}."), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        if unique.is_empty() {
            reject("Name the social accounts for this row, or choose accounts for rows that name none.".into(), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        let link = cell_of(row, c("link"));
        if !link.is_empty() && !(HTTP_LINK.is_match(&link) && link.split_once("//").is_some_and(|(_, r)| !r.is_empty() && !r.chars().any(js_space))) {
            reject(format!("\"{link}\" is not an http or https address."), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        let (media, not_addresses) = media_of(&cell_of(row, c("media")));
        if let Some(first) = not_addresses.first() {
            let media_header = c("media").and_then(|at| header.get(at).cloned()).unwrap_or_else(|| "media".into());
            reject(format!("{media_header}: \"{first}\" is not an https address of an image or a video."), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        let mut versions: Map<String, Value> = Map::new();
        let mut wrong: Vec<String> = Vec::new();
        for col_own in &own {
            let value = cell_of(row, Some(col_own.at));
            if value.is_empty() {
                continue;
            }
            let on: Vec<&Row> = unique.iter().filter(|a| field(a, "network").as_str() == Some(col_own.network.name().as_str())).collect();
            if on.is_empty() {
                continue;
            }
            let part = match &col_own.field {
                NetworkField::Setting(setting) => match setting_value(setting, &value) {
                    Ok(got) => json!({ "options": { text(setting.get("key").unwrap_or(&Value::Null)): got } }),
                    Err(why) => {
                        wrong.push(format!("{}: {why}.", col_own.header));
                        continue;
                    }
                },
                NetworkField::Text => json!({ "text": value }),
                NetworkField::FirstComment => json!({ "firstComment": value }),
                NetworkField::Media => {
                    let (got, bad) = media_of(&value);
                    if let Some(first) = bad.first() {
                        wrong.push(format!("{}: \"{first}\" is not an https address of an image or a video.", col_own.header));
                        continue;
                    }
                    json!({ "media": got })
                }
            };
            for a in on {
                let mut v = versions.get(&id_of(a)).and_then(Value::as_object).cloned().unwrap_or_default();
                let old_options = v.get("options").and_then(Value::as_object).cloned();
                for (k, x) in part.as_object().cloned().unwrap_or_default() {
                    v.insert(k, x);
                }
                if let Some(new_options) = part.get("options").and_then(Value::as_object) {
                    let mut merged = old_options.unwrap_or_default();
                    for (k, x) in new_options {
                        merged.insert(k.clone(), x.clone());
                    }
                    v.insert("options".into(), Value::Object(merged));
                }
                versions.insert(id_of(a), Value::Object(v));
            }
        }
        if !wrong.is_empty() {
            reject(wrong.join(" "), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        let first_comment = cell_of(row, c("firstComment"));
        let content = json!({
            "text": cell_of(row, c("text")),
            "media": media,
            "link": if link.is_empty() { Value::Null } else { json!(link) },
            "firstComment": if first_comment.is_empty() { Value::Null } else { json!(first_comment) },
            "versions": versions,
        });
        if values.is_none() && serde_json::to_string(&content).unwrap_or_default().contains("{{") {
            values = Some(post_values(&ctx, None, &Map::new()).await?);
        }
        let ids: Vec<String> = unique.iter().map(id_of).collect();
        let takers = comment_takers(&nets, &unique).await?;
        let filled = filled_post(&ctx, &content, &ids, values.as_ref(), Some(&takers)).await?;
        let mut problems = filled.problems.clone();
        problems.extend(check_post(&filled.content, &unique, &nets).await?);
        if !problems.is_empty() {
            reject(problems.iter().map(|p| text(p.get("message").unwrap_or(&Value::Null))).collect::<Vec<_>>().join(" "), &goes_to, &mut results, &mut rejected_rows);
            continue;
        }
        let mut tags: Vec<String> = Vec::new();
        for t in entries_of(&cell_of(row, c("tags"))) {
            let t = first_characters(&t, TAG_CHARACTERS);
            if !tags.contains(&t) {
                tags.push(t);
            }
        }
        tags.truncate(50);
        let content = if filled.value_names.is_empty() {
            content
        } else {
            let mut c = content.as_object().cloned().unwrap_or_default();
            c.insert("valueNames".into(), Value::Object(filled.value_names.clone()));
            Value::Object(c)
        };
        planned.push(Planned { n, at: when, accounts: unique, content, tags, notes: first_characters(&cell_of(row, c("notes")), NOTE_CHARACTERS) });
    }
    let mut rules: HashMap<usize, Option<String>> = HashMap::new();
    for p in &planned {
        rules.insert(p.n, outside_agent_rule(&ctx, &nets, &p.accounts).await?);
    }
    let going: Vec<&Planned> = planned.iter().filter(|p| rules.get(&p.n).is_some_and(Option::is_none)).collect();
    if !preview && !going.is_empty() && ctx.not_by_a_person() && !ctx.approved {
        let mut where_to: Vec<String> = Vec::new();
        for p in &going {
            for a in &p.accounts {
                let name = text(field(a, "name"));
                if !where_to.contains(&name) {
                    where_to.push(name);
                }
            }
        }
        let rows_said: Vec<String> = going.iter().map(|p| format!("row {} at {}", p.n, madops_base::json::iso_ms(p.at))).collect();
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!(
                "Scheduling {} social post{} from a file to {}: {}.",
                going.len(),
                if going.len() == 1 { "" } else { "s" },
                where_to.join(", "),
                rows_said.join("; ")
            ),
            count: Some(going.len() as u64),
            cost: None,
            later: false,
        }));
    }
    let (mut scheduled, mut drafted) = (0, 0);
    for p in &planned {
        let draft_only = rules.get(&p.n).cloned().flatten();
        let account_ids: Vec<String> = p.accounts.iter().map(id_of).collect();
        let tailored: Vec<String> = p.content.get("versions").and_then(Value::as_object).map(|v| v.keys().cloned().collect()).unwrap_or_default();
        let words = first_characters(&text(&p.content["text"]), 140);
        let at = madops_base::json::iso_ms(p.at);
        let reason = draft_only.clone().map_or(Value::Null, Value::String);
        if preview {
            results.push(json!({ "row": p.n, "status": "ready", "postId": null, "at": at, "reason": reason, "accountIds": account_ids, "words": words, "tailored": tailored }));
            continue;
        }
        let mut values = obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("type", json!("social")),
            ("status", json!(if draft_only.is_none() { "scheduled" } else { "draft" })),
            ("scheduled_at", json!(at)),
            ("content", p.content.clone()),
            ("account_ids", json!(account_ids)),
            ("tags", json!(p.tags)),
            ("notes", json!(p.notes)),
        ]);
        if draft_only.is_none() {
            values.insert("scheduled_by".into(), serde_json::to_value(scheduled_by(&ctx.tenant, "social.posts.import")).unwrap_or(Value::Null));
        }
        values.insert("created_by".into(), json!(principal_of(&ctx)));
        let post = insert_row(db, &place, &CAMPAIGN, &values).await?;
        log_change(&ctx, &CAMPAIGN, None, &post);
        if draft_only.is_none() {
            queue_post(db, &place, &post, now_ms, None).await?;
            scheduled += 1;
        } else {
            drafted += 1;
        }
        results.push(json!({
            "row": p.n,
            "status": if draft_only.is_none() { "scheduled" } else { "drafted" },
            "postId": id_of(&post),
            "at": at,
            "reason": reason,
            "accountIds": account_ids,
            "words": words,
            "tailored": tailored,
        }));
    }
    results.sort_by_key(|r| r["row"].as_u64().unwrap_or(0));
    let rejected = results.iter().filter(|r| r["status"] == "rejected").count();
    ctx.activity.event(BusinessEventInput::new(
        if preview { "marketing.social-posts.import-previewed" } else { "marketing.social-posts.imported" },
        obj(vec![("scheduled", json!(scheduled)), ("drafted", json!(drafted)), ("rejected", json!(rejected))]),
    ));
    let rejected_csv = if rejected_rows.is_empty() {
        Value::Null
    } else {
        let mut head: Vec<Value> = data_columns.iter().map(|at| header.get(*at).map_or(Value::Null, |h| json!(h))).collect();
        head.push(json!("reason"));
        let mut all = vec![head];
        all.extend(rejected_rows);
        json!(to_csv(&all))
    };
    Ok(json!({ "preview": preview, "scheduled": scheduled, "drafted": drafted, "rejected": rejected, "rows": results, "rejectedCsv": rejected_csv, "ignoredColumns": ignored }))
}

async fn import_template(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let accounts = accounts_by_key(db_of(&ctx)?, &place).await?;
    let zone = zone_here(&ctx).await?;
    let col = |header: String, means: String, network: Value| json!({ "header": header, "means": means, "network": network });
    let mut columns = vec![
        col("text".into(), "The post's words.".into(), Value::Null),
        col("time".into(), format!("When it goes: a date and time in the Sub-account's time zone ({zone}), as 2027-01-18 09:00, or an instant with its offset."), Value::Null),
        col("accounts".into(), "The social accounts it goes to, by name or id, separated by ; or |.".into(), Value::Null),
        col("media".into(), "Images or videos by their https addresses, separated by spaces or ;. A video by its ending (.mp4, .mov, .webm).".into(), Value::Null),
        col("link".into(), "A link the post carries (http or https).".into(), Value::Null),
        col("first comment".into(), "A comment posted under it, on the networks that take one.".into(), Value::Null),
        col("tags".into(), "Tags for the planner, separated by ; or |.".into(), Value::Null),
        col("notes".into(), "Internal notes: never published.".into(), Value::Null),
    ];
    let mut seen: Vec<String> = Vec::new();
    for account in &accounts.all {
        let Some(network) = nets.get(&text(field(account, "network"))).await? else { continue };
        if seen.contains(&network.name()) {
            continue;
        }
        seen.push(network.name());
        let label = network.label();
        let rules = network.fact("rules").clone();
        columns.push(col(format!("{label} text"), format!("{label}'s own words, at most {} characters.", madops_base::z::value_string(rules.get("maxText").unwrap_or(&Value::Null))), json!(network.name())));
        columns.push(col(format!("{label} media"), format!("{label}'s own images or videos by their https addresses."), json!(network.name())));
        if madops_base::js::truthy(rules.get("firstComment").unwrap_or(&Value::Null)) {
            columns.push(col(format!("{label} first comment"), format!("{label}'s own first comment."), json!(network.name())));
        }
        for setting in settings_of(&network) {
            let values = match setting.get("kind").and_then(Value::as_str) {
                Some("switch") => "yes or no".to_owned(),
                Some("choice") => format!(
                    "one of {}",
                    setting.get("choices").and_then(Value::as_array).cloned().unwrap_or_default().iter().map(|c| text(c.get("label").unwrap_or(&Value::Null))).collect::<Vec<_>>().join(", ")
                ),
                _ => match setting.get("maxLength") {
                    None | Some(Value::Null) => "words".to_owned(),
                    Some(max) => format!("words, at most {} characters", madops_base::z::value_string(max)),
                },
            };
            let setting_label = text(setting.get("label").unwrap_or(&Value::Null));
            columns.push(col(
                format!("{label} {setting_label}"),
                format!("{label}: {setting_label} ({values}). Empty: {}", text(setting.get("unset").unwrap_or(&Value::Null))),
                json!(network.name()),
            ));
        }
    }
    let tz = if wall_clock::is_time_zone(&zone) { zone.as_str() } else { "UTC" };
    let in_a_week = wall_clock::add_days(wall_clock::date_of(ctx.now(), tz).as_str(), 7);
    let account_keys: Vec<String> = accounts
        .all
        .iter()
        .map(|a| {
            let name = text(field(a, "name"));
            let named = accounts.matches(&name);
            if !js_trim(&name).is_empty() && plain_cell(&name) == name && !name.contains([';', '|']) && named.len() == 1 && id_of(&named[0]) == id_of(a) { name } else { id_of(a) }
        })
        .collect();
    let mut example: HashMap<&str, String> = HashMap::new();
    example.insert("text", "Our spring menu is here: wild garlic ramen, all week.".into());
    example.insert("time", format!("{} 09:00", in_a_week.as_str()));
    example.insert("accounts", account_keys.join("; "));
    example.insert("tags", "spring".into());
    let headers: Vec<Value> = columns.iter().map(|c| c["header"].clone()).collect();
    let cells: Vec<Value> = columns.iter().map(|c| json!(example.get(c["header"].as_str().unwrap_or_default()).cloned().unwrap_or_default())).collect();
    Ok(json!({ "filename": "social-posts-template.csv", "contentType": "text/csv", "csv": to_csv(&[headers, cells]), "columns": columns }))
}

fn queue_out(row: &Row) -> Value {
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    json!({
        "id": id_of(row),
        "name": text(field(row, "name")),
        "accountIds": or_empty(field(row, "account_ids")),
        "slots": or_empty(field(row, "slots")),
        "timeZone": text(field(row, "time_zone")),
        "posts": or_empty(field(row, "posts")),
        "recycle": field(row, "recycle").as_bool() == Some(true),
        "nextIndex": crate::objects::js_number_value(number(field(row, "next_index"))),
        "active": field(row, "active").as_bool() == Some(true),
        "nextAt": iso_or_null(field(row, "next_at")),
    })
}

fn next_slot(slots: &[Value], zone: &str, after: i64) -> Option<i64> {
    if slots.is_empty() {
        return None;
    }
    let tz = if wall_clock::is_time_zone(zone) { zone } else { "UTC" };
    let today = wall_clock::date_of(after, tz);
    let mut best: Option<i64> = None;
    for d in 0..=7 {
        let date = wall_clock::add_days(today.as_str(), d);
        for slot in slots {
            if wall_clock::weekday_of(date.as_str()) != slot.get("weekday").and_then(Value::as_i64) {
                continue;
            }
            let at = wall_clock::instant_at(date.as_str(), &text(slot.get("time").unwrap_or(&Value::Null)), tz);
            if at > after && best.is_none_or(|b| at < b) {
                best = Some(at);
            }
        }
    }
    best
}

async fn posts_of(ctx: &Ctx, db: &Db, place: &Place, nets: &SocialNets, items: &[Value], account_ids: &[String]) -> Result<Vec<Value>, Error> {
    let mut params = place_params(place);
    params.push(Param::array(account_ids));
    let accounts = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &params).await?);
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let media = resolve_media(ctx, item.get("media").and_then(Value::as_array), &format!("posts.{i}.media")).await?.unwrap_or_default();
        let mut post = obj(vec![
            ("text", json!(item.get("text").and_then(Value::as_str).unwrap_or_default())),
            ("media", Value::Array(media)),
            ("link", item.get("link").cloned().unwrap_or(Value::Null)),
            ("firstComment", item.get("firstComment").cloned().unwrap_or(Value::Null)),
        ]);
        let mut content = post.clone();
        content.insert("versions".into(), json!({}));
        let (problems, value_names) = checked_as_sent(ctx, &Value::Object(content), &accounts, nets).await?;
        if !problems.is_empty() {
            let words: Vec<String> = problems.iter().map(|p| text(p.get("message").unwrap_or(&Value::Null))).collect();
            return Err(invalid(format!("posts.{i}"), format!("Post {}: {}", i + 1, words.join(" "))).into());
        }
        if !value_names.is_empty() {
            post.insert("valueNames".into(), Value::Object(value_names));
        }
        out.push(Value::Object(post));
    }
    Ok(out)
}

async fn account_ids_here(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<String>, Error> {
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let mut params = place_params(place);
    params.push(Param::array(&unique));
    let found = db.query("SELECT id FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND status <> 'disconnected'", &params).await?;
    if found.len() != unique.len() {
        return Err(not_found().into());
    }
    Ok(unique)
}

async fn live_queue(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    match load_row(db, place, &QUEUE, id, lock).await? {
        Some(row) if field(&row, "deleted_at").is_null() => Ok(row),
        _ => Err(not_found().into()),
    }
}

fn scheduled_by_value(ctx: &Ctx) -> Value {
    serde_json::to_value(scheduled_by(&ctx.tenant, SCHEDULE_TOOL)).unwrap_or(Value::Null)
}

async fn queues_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let account_ids = account_ids_here(db, &place, &str_list(&input["accountIds"])).await?;
    let posts = posts_of(&ctx, db, &place, &nets, input["posts"].as_array().map_or(&[][..], Vec::as_slice), &account_ids).await?;
    let zone = zone_here(&ctx).await?;
    let name = text(&input["name"]);
    let recycle = input.get("recycle").and_then(Value::as_bool).unwrap_or(false);
    let slots = input["slots"].clone();
    let mut params = place_params(&place);
    params.push(Param::from(name.as_str()));
    let taken = db.query("SELECT * FROM social_queues WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3) AND deleted_at IS NULL", &params).await?.first().map(row_of);
    if let Some(taken) = taken {
        let same = same_stored(field(&taken, "account_ids"), &json!(account_ids))
            && same_stored(field(&taken, "slots"), &slots)
            && same_stored(field(&taken, "posts"), &json!(posts))
            && field(&taken, "recycle").as_bool() == Some(recycle);
        if same {
            return Ok(kept(&ctx, queue_out(&taken)));
        }
        return Err(invalid("name", format!("There is a queue named \"{}\" already; choose another name, or change that one.", text(field(&taken, "name")))).into());
    }
    let next_at = next_slot(slots.as_array().map_or(&[][..], Vec::as_slice), &zone, ctx.now());
    let row = insert_row(
        db,
        &place,
        &QUEUE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", json!(name)),
            ("account_ids", json!(account_ids)),
            ("slots", slots),
            ("time_zone", json!(zone)),
            ("posts", json!(posts)),
            ("recycle", json!(recycle)),
            ("next_at", next_at.map_or(Value::Null, |at| json!(madops_base::json::iso_ms(at)))),
            ("scheduled_by", scheduled_by_value(&ctx)),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &QUEUE, None, &row);
    plan_queue(db, &row, ctx.now()).await?;
    Ok(queue_out(&row))
}

async fn queues_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let before = live_queue(db, &place, &text(&input["id"]), true).await?;
    let mut values = Map::new();
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        let mut params = place_params(&place);
        params.push(Param::from(name));
        params.push(Param::from(id_of(&before).as_str()));
        let taken = db.query("SELECT id FROM social_queues WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3) AND deleted_at IS NULL AND id <> $4", &params).await?;
        if !taken.is_empty() {
            return Err(invalid("name", format!("There is a queue named \"{name}\" already; choose another name.")).into());
        }
        values.insert("name".into(), json!(name));
    }
    let account_ids = match input.get("accountIds") {
        None => str_list(field(&before, "account_ids")),
        Some(ids) => account_ids_here(db, &place, &str_list(ids)).await?,
    };
    if input.get("accountIds").is_some() {
        values.insert("account_ids".into(), json!(account_ids));
    }
    if let Some(items) = input.get("posts").and_then(Value::as_array) {
        let posts = json!(posts_of(&ctx, db, &place, &nets, items, &account_ids).await?);
        let changed = !same_stored(&posts, field(&before, "posts"));
        values.insert("posts".into(), posts);
        if changed {
            values.insert("next_index".into(), json!(0));
        }
    }
    if let Some(recycle) = input.get("recycle") {
        values.insert("recycle".into(), recycle.clone());
    }
    if let Some(active) = input.get("active") {
        values.insert("active".into(), active.clone());
    }
    let slots: Vec<Value> = match input.get("slots").and_then(Value::as_array) {
        Some(s) => s.clone(),
        None => field(&before, "slots").as_array().cloned().unwrap_or_default(),
    };
    if let Some(s) = input.get("slots") {
        values.insert("slots".into(), s.clone());
        values.insert("time_zone".into(), json!(zone_here(&ctx).await?));
    }
    let input_active = input.get("active").and_then(Value::as_bool);
    let active = input_active.unwrap_or(field(&before, "active").as_bool() == Some(true));
    if input.get("slots").is_some() || (input_active == Some(true) && field(&before, "active").as_bool() != Some(true)) {
        let zone = values.get("time_zone").map_or_else(|| text(field(&before, "time_zone")), text);
        let at = if active { next_slot(&slots, &zone, ctx.now()) } else { None };
        values.insert("next_at".into(), at.map_or(Value::Null, |at| json!(madops_base::json::iso_ms(at))));
    } else if input_active == Some(false) {
        values.insert("next_at".into(), Value::Null);
    }
    if values.keys().any(|k| k != "name") {
        values.insert("scheduled_by".into(), scheduled_by_value(&ctx));
    }
    let (row, changed) = change_row(&ctx, db, &place, &QUEUE, &before, &values, false).await?;
    if !changed {
        return Ok(kept(&ctx, queue_out(&row)));
    }
    plan_queue(db, &row, ctx.now()).await?;
    Ok(queue_out(&row))
}

async fn queues_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &QUEUE, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    if !field(&before, "deleted_at").is_null() {
        return Ok(kept(&ctx, queue_out(&before)));
    }
    let (row, _) = change_row(&ctx, db, &place, &QUEUE, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    plan_queue(db, &row, ctx.now()).await?;
    Ok(queue_out(&row))
}

async fn queues_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(queue_out(&live_queue(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false).await?))
}

async fn queues_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(&db_of(&ctx)?.query("SELECT * FROM social_queues WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY lower(name), id", &place_params(&place)).await?);
    Ok(json!({ "queues": found.iter().map(queue_out).collect::<Vec<_>>() }))
}

async fn queues_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: madops_base::seams::engine::DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "queueId": null, "postId": null });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let id = match event.data.get("queueId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none)),
    };
    let queue = load_row(db, &place, &QUEUE, &id, true).await?;
    let Some(queue) = queue.filter(|q| field(q, "deleted_at").is_null() && field(q, "active").as_bool() == Some(true)) else {
        return Ok(kept(&ctx, json!({ "queueId": id, "postId": null })));
    };
    let now_ms = ctx.now();
    let posts = field(&queue, "posts").as_array().cloned().unwrap_or_default();
    let index = number(field(&queue, "next_index"));
    let item = if index >= 0.0 && index.fract() == 0.0 { posts.get(index as usize).cloned() } else { None };
    let slots = field(&queue, "slots").as_array().cloned().unwrap_or_default();
    let account_ids = str_list(field(&queue, "account_ids"));
    let mut post_id: Option<String> = None;
    if let Some(item) = item {
        let made = json!({ "text": item["text"], "media": item["media"], "link": item["link"], "firstComment": item["firstComment"], "versions": {} });
        let mut names = item.get("valueNames").and_then(Value::as_object).cloned().unwrap_or_default();
        for (k, v) in filled_post(&ctx, &made, &account_ids, None, None).await?.value_names {
            names.insert(k, v);
        }
        let post = insert_row(
            db,
            &place,
            &CAMPAIGN,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("type", json!("social")),
                ("status", json!("scheduled")),
                ("scheduled_at", json!(madops_base::json::iso_ms(now_ms))),
                ("content", with_value_names(&made, &names)),
                ("account_ids", if field(&queue, "account_ids").is_null() { json!([]) } else { field(&queue, "account_ids").clone() }),
                ("tags", json!([text(field(&queue, "name"))])),
                ("notes", json!(format!("From the queue \"{}\".", text(field(&queue, "name"))))),
                ("scheduled_by", field(&queue, "scheduled_by").clone()),
                ("created_by", json!(text(field(&queue, "created_by")))),
            ]),
        )
        .await?;
        log_change(&ctx, &CAMPAIGN, None, &post);
        queue_post(db, &place, &post, now_ms, None).await?;
        post_id = Some(id_of(&post));
    }
    let last = index + 1.0 >= posts.len() as f64;
    let goes_on = !last || field(&queue, "recycle").as_bool() == Some(true);
    let next_at = if goes_on { next_slot(&slots, &text(field(&queue, "time_zone")), now_ms + 1_000) } else { None };
    let (row, _) = change_row(
        &ctx,
        db,
        &place,
        &QUEUE,
        &queue,
        &obj(vec![
            ("next_index", if last { json!(0) } else { crate::objects::js_number_value(index + 1.0) }),
            ("active", json!(goes_on)),
            ("next_at", next_at.map_or(Value::Null, |at| json!(madops_base::json::iso_ms(at)))),
        ]),
        false,
    )
    .await?;
    plan_queue(db, &row, now_ms).await?;
    if let Some(post_id) = &post_id {
        ctx.activity.event(BusinessEventInput::new("marketing.social-queue.published", obj(vec![("queueId", json!(id_of(&queue))), ("postId", json!(post_id))])));
    }
    Ok(json!({ "queueId": id_of(&queue), "postId": post_id }))
}

pub fn bulk_tools() -> Vec<Tool> {
    vec![
        // social.posts.import
        record_tool(Tool {
            name: "social.posts.import",
            title: "Schedule many social posts from a CSV file",
            description: "Schedules a post for each row of a CSV file (its text as csv): columns map to text, time, media links, social accounts (names or ids, separated by ; or |), link, first comment, tags (separated by ; or |) and internal notes, by the headers' names unless columns says which. A network's own columns give each of the row's accounts on that network its own version: the network's name or label, then text, media, first comment or one of its settings by key or label (Instagram text, LinkedIn Page media, YouTube title, TikTok privacyLevel); a setting's cell is yes or no for a switch, a choice by its value or label, else words; an empty cell leaves the post's own. social.posts.import.template answers the columns for this Sub-account's networks. A time is an instant with its offset or a date and time (2027-01-18 09:00) in the Sub-account's time zone; media are https addresses. Each row is checked as a single post would be, its own versions included and its custom values filled in; a row with a past time, an unknown account, a custom value or business field with nothing to fill it, a media cell holding something other than an https address, a setting's value the network does not take or a post outside its networks' rules is rejected with its reason, and rejectedCsv holds those rows to fix and import again. Each row answers where it goes and its words; ignoredColumns names the headers that mean nothing here. preview checks and schedules nothing. The import is one Activity log entry, undone in one step while none of its posts went out. An internal agent's import needs a person's approval naming the posts.",
            input: z::object([("csv", z::string().min(1).max(2000000)), ("columns", z::object([("text", z::string().optional()), ("at", z::string().optional()), ("media", z::string().optional()), ("accounts", z::string().optional()), ("link", z::string().optional()), ("firstComment", z::string().optional()), ("tags", z::string().optional()), ("notes", z::string().optional())]).optional().describe("Which header holds each field, when the headers are named otherwise.")), ("accountIds", z::array(ID.clone()).max(50).optional().describe("The accounts for rows that name none.")), ("preview", z::boolean().optional())]),
            output: z::object([("preview", z::boolean()), ("scheduled", z::number().int()), ("drafted", z::number().int()), ("rejected", z::number().int()), ("rows", z::array(z::object([("row", z::number().int().describe("The row of the file, the header being row 1.")), ("status", z::enumeration(&["scheduled", "ready", "drafted", "rejected"])), ("postId", ID.clone().nullable()), ("at", instant().nullable()), ("reason", z::string().nullable()), ("accountIds", z::array(ID.clone()).describe("The social accounts the row goes to (none when they could not be read).")), ("words", z::string().describe("The post's own words, at most their first 140 characters.")), ("tailored", z::array(ID.clone()).describe("The accounts the row gives a version of their own through its network's columns."))]))), ("rejectedCsv", z::string().nullable()), ("ignoredColumns", z::array(z::string()).describe("Headers that name no field here, left out of every post."))]),
            tables: vec!["campaigns", "campaign_targets"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "csv": "text,time\nOpen late on Friday,2027-01-22 09:00\n", "preview": true }), json!({ "csv": "text,time,accounts,instagram text\nOpen late on Friday,2027-01-22 09:00,Mill Street Noodle Bar,Open late on Friday #ramen\n", "preview": true })],
            includes: vec!["settings.get", "custom-values.list", "phone-numbers.list"],
            performs: Some(Arc::new(|input: &Value| if input.get("preview").and_then(Value::as_bool) == Some(true) { Vec::new() } else { posts_actions(true, false) })),
            handler: handler(posts_import),
            ..Tool::default()
        }),
        // social.posts.import.template
        record_tool(Tool {
            name: "social.posts.import.template",
            title: "Download the social posts CSV template",
            description: "The CSV template social.posts.import reads, for this Sub-account: the post's own columns (text, time, accounts, media, link, first comment, tags, notes), then each connected network's own columns (its text, media, first comment where it takes one, and each of its settings, with the values each takes), and one example row naming the connected accounts. A network's empty cell leaves the post's own.",
            input: z::object([]),
            output: z::object([("filename", z::string()), ("contentType", z::string()), ("csv", z::string()), ("columns", z::array(z::object([("header", z::string()), ("means", z::string()), ("network", z::string().nullable().describe("The network whose own column it is (its name), null for the post's own."))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({  })],
            includes: vec!["settings.get"],
            handler: handler(import_template),
            ..Tool::default()
        }),
        // social.queues.create
        record_tool(Tool {
            name: "social.queues.create",
            title: "Make a category queue of social posts",
            description: "Makes a category queue: reusable posts in order for chosen social accounts, one published at each weekly slot (a weekday and a time in the Sub-account's time zone); with recycle it starts again from the first after the last, else it stops. Each post is checked against its accounts' networks' rules. An internal agent's queue needs a person's approval.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("accountIds", z::array(ID.clone()).min(1).max(50)), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))])).min(1).max(50)), ("posts", z::array(z::object([("text", z::string().max(10000).optional()), ("media", z::array(media_item()).max(20).optional()), ("link", z::string().regex("^https?:\\/\\/", None).max(2000).nullable().optional()), ("firstComment", z::string().max(2200).nullable().optional())])).min(1).max(200)), ("recycle", z::boolean().optional().describe("Start again from the first post after the last."))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("posts", z::array(z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable())]))), ("recycle", z::boolean()), ("nextIndex", z::number().int()), ("active", z::boolean()), ("nextAt", instant().nullable())]),
            tables: vec!["social_queues"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "name": "Tips", "accountIds": [EXAMPLE_ID], "slots": [{ "weekday": 1, "time": "10:00" }, { "weekday": 4, "time": "10:00" }], "posts": [{ "text": "Tip one" }, { "text": "Tip two" }], "recycle": true })],
            includes: vec!["settings.get", "media.files.get", "custom-values.list", "phone-numbers.list"],
            performs: Some(Arc::new(|_: &Value| posts_actions(true, false))),
            handler: handler(queues_create),
            ..Tool::default()
        }),
        // social.queues.update
        record_tool(Tool {
            name: "social.queues.update",
            title: "Change a category queue",
            description: "Changes a queue: its name, accounts, slots, posts (in order; the next post to go starts from the first when the posts change), recycling, or pauses it (active false) and starts it again.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("accountIds", z::array(ID.clone()).min(1).max(50).optional()), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))])).min(1).max(50).optional()), ("posts", z::array(z::object([("text", z::string().max(10000).optional()), ("media", z::array(media_item()).max(20).optional()), ("link", z::string().regex("^https?:\\/\\/", None).max(2000).nullable().optional()), ("firstComment", z::string().max(2200).nullable().optional())])).min(1).max(200).optional()), ("recycle", z::boolean().optional()), ("active", z::boolean().optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("posts", z::array(z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable())]))), ("recycle", z::boolean()), ("nextIndex", z::number().int()), ("active", z::boolean()), ("nextAt", instant().nullable())]),
            tables: vec!["social_queues"],
            action_class: ActionClass::Reversible,
            sensitive: Some(Sensitivity { agents_only: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "active": false }), json!({ "id": EXAMPLE_ID, "recycle": true })],
            includes: vec!["settings.get", "media.files.get", "custom-values.list", "phone-numbers.list"],
            performs: Some(Arc::new(|_: &Value| posts_actions(true, false))),
            handler: handler(queues_update),
            ..Tool::default()
        }),
        // social.queues.delete
        record_tool(Tool {
            name: "social.queues.delete",
            title: "Delete a category queue",
            description: "Puts a queue in the trash: nothing more goes from it; posts it published stay. Undo brings it back with its next slot.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("posts", z::array(z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable())]))), ("recycle", z::boolean()), ("nextIndex", z::number().int()), ("active", z::boolean()), ("nextAt", instant().nullable())]),
            tables: vec!["social_queues"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(queues_delete),
            ..Tool::default()
        }),
        // social.queues.get
        record_tool(Tool {
            name: "social.queues.get",
            title: "Read a category queue",
            description: "One queue: its accounts, weekly slots, posts in order, the next post to go and when.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("posts", z::array(z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable())]))), ("recycle", z::boolean()), ("nextIndex", z::number().int()), ("active", z::boolean()), ("nextAt", instant().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(queues_get),
            ..Tool::default()
        }),
        // social.queues.list
        record_tool(Tool {
            name: "social.queues.list",
            title: "List category queues",
            description: "The Sub-account's category queues by name, each with its next slot.",
            input: z::object([]),
            output: z::object([("queues", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("accountIds", z::array(ID.clone())), ("slots", z::array(z::object([("weekday", z::number().int().gte(0).lte(6).describe("0 is Sunday, 6 Saturday.")), ("time", z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("A time as HH:MM.")))]))), ("timeZone", z::string()), ("posts", z::array(z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable())]))), ("recycle", z::boolean()), ("nextIndex", z::number().int()), ("active", z::boolean()), ("nextAt", instant().nullable())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({  })],
            handler: handler(queues_list),
            ..Tool::default()
        }),
        // social.queues.run
        record_tool(Tool {
            name: "social.queues.run",
            title: "Publish a queue's next post at its slot",
            description: "For the platform's timers only: at a queue's weekly slot, its next post is published to its accounts, and the queue moves on to the next post (starting again from the first when it recycles) and the next slot.",
            input: due_event(),
            output: z::object([("queueId", ID.clone().nullable()), ("postId", ID.clone().nullable())]),
            tables: vec!["social_queues", "campaigns", "campaign_targets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A post a queue published is the network's now; delete it to ask the network to remove it."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "marketing", action: RoleAction::Publish },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own posts and queues for its own accounts.") },
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "social.queues.slot-due", "recordKind": null, "recordId": null, "data": { "queueId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-01-18T10:00:00.000Z" })],
            platform_calls: vec!["custom-values.list", "phone-numbers.list"],
            handler: handler(queues_run),
            ..Tool::default()
        }),
    ]
}
