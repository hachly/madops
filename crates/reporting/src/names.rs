// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::indexmap::IndexSet;
use madops_base::record::{LoadFields, Place, load_fields, named_records, rows, text};
use madops_base::seams::declared::reporting::{MetricSource, OrderedMetricDefinition};
use serde_json::{Map, Value, json};

use crate::common::{Memo, Reader};
use crate::engine::CLIENT_BREAKDOWN;
use crate::words::{said, say};

type Names = HashMap<String, String>;

const MOST_READ_ONE_BY_ONE: usize = 50;
const MOST_PAGES: usize = 20;

const FIELDS: [(&str, &str); 47] = [
    ("accountId", "Social account"),
    ("adAccountId", "Ad account"),
    ("adCampaignId", "Ad campaign"),
    ("adId", "Ad"),
    ("adSetId", "Ad set"),
    ("affiliateId", "Affiliate"),
    ("calendarId", "Calendar"),
    ("campaignId", "Campaign"),
    ("channel", "Channel"),
    (CLIENT_BREAKDOWN, "Sub-account"),
    ("closeDateSlips", "Times the close date moved"),
    ("closedOn", "Closed on"),
    ("competitorId", "Competitor"),
    ("contactId", "Contact"),
    ("direction", "Direction"),
    ("expectedCloseDate", "Expected close date"),
    ("firstSource", "First source"),
    ("formId", "Form"),
    ("funnelId", "Funnel"),
    ("latestSource", "Latest source"),
    ("ledToReview", "Led to a review"),
    ("lostReason", "Lost reason"),
    ("network", "Network"),
    ("numberId", "Phone number"),
    ("outcome", "Outcome"),
    ("ownerId", "Owner"),
    ("pageId", "Page"),
    ("pipelineId", "Pipeline"),
    ("postId", "Social post"),
    ("productId", "Product"),
    ("programId", "Affiliate program"),
    ("rating", "Rating"),
    ("reason", "Reason"),
    ("replied", "Replied"),
    ("site", "Review site"),
    ("source", "Source"),
    ("sourceId", "Review source"),
    ("stageEnteredAt", "Entered the stage on"),
    ("stageId", "Stage"),
    ("stagesEntered", "Stages entered"),
    ("status", "Status"),
    ("step", "Step"),
    ("tags", "Tags"),
    ("userId", "Team member"),
    ("utmCampaign", "UTM campaign"),
    ("utmSource", "UTM source"),
    ("version", "Version"),
];

const WORDS: [(&str, &[(&str, &str)]); 10] = [
    (
        "channel",
        &[("sms", "SMS"), ("mms", "MMS"), ("whatsapp", "WhatsApp"), ("tiktok", "TikTok"), ("gmb", "Google Business Profile")],
    ),
    ("network", &[("tiktok", "TikTok"), ("linkedin", "LinkedIn"), ("youtube", "YouTube"), ("gmb", "Google Business Profile"), ("google-business", "Google Business Profile")]),
    ("site", &[("manual", "Added by hand"), ("google", "Google"), ("facebook", "Facebook"), ("yelp", "Yelp")]),
    ("reason", &[("expired", "Access ended"), ("left", "Left by themselves"), ("removed", "Removed by your team")]),
    ("replied", &[("yes", "Replied"), ("no", "Not replied")]),
    ("rating", &[("1", "1 star"), ("2", "2 stars"), ("3", "3 stars"), ("4", "4 stars"), ("5", "5 stars")]),
    ("matched", &[("true", "Matched"), ("false", "Not matched")]),
    ("weekday", &[("1", "Monday"), ("2", "Tuesday"), ("3", "Wednesday"), ("4", "Thursday"), ("5", "Friday"), ("6", "Saturday"), ("7", "Sunday")]),
    ("version", &[("a", "Version A"), ("b", "Version B")]),
    (
        "source",
        &[
            ("booking-page", "Booking page"),
            ("embed", "Booking widget on a website"),
            ("staff", "Booked by your team"),
            ("ai-agent", "AI agent"),
            ("workflow", "Workflow"),
            ("client-portal", "Client Portal"),
            ("app", "Connected app"),
            ("import", "Imported"),
        ],
    ),
];

const CODED: [&str; 10] = ["status", "channel", "direction", "outcome", "network", "site", "startedBy", "triggerKind", "reason", "ledToReview"];
const SOURCES: [&str; 5] = ["source", "latestSource", "firstSource", "utmSource", "utmCampaign"];

static CODE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[a-z0-9]+(?:[._-][a-z0-9]+)*$").expect("code pattern"));

struct Thing {
    word: &'static str,
    lists: &'static [(&'static str, &'static str)],
    one: Option<&'static str>,
}

fn thing(field: &str) -> Option<Thing> {
    const PIPELINES: &[(&str, &str)] = &[("pipelines.list", "{}"), ("pipelines.list", r#"{"trash":true}"#)];
    let (word, lists, one): (_, &'static [(&str, &str)], _) = match field {
        "pipelineId" => ("pipeline", PIPELINES, None),
        "stageId" | "stagesEntered" => ("stage", PIPELINES, None),
        "calendarId" => ("Calendar", &[("calendars.list", "{}"), ("calendars.list", r#"{"trash":true}"#)], None),
        "numberId" => ("phone number", &[("phone-numbers.list", r#"{"includeReleased":true}"#)], None),
        "workflowId" => ("workflow", &[("workflows.list", r#"{"limit":100}"#), ("workflows.list", r#"{"limit":100,"trash":true}"#)], None),
        "funnelId" => ("funnel", &[("sites.projects.list", r#"{"type":"funnel"}"#), ("sites.projects.list", r#"{"type":"funnel","trash":true}"#)], None),
        "formId" => ("form", &[("sites.projects.list", r#"{"trash":true}"#)], Some("sites.forms.get")),
        "pageId" => ("page", &[], Some("sites.pages.get")),
        "adAccountId" => ("ad account", &[("ad-accounts.list", "{}")], None),
        "adCampaignId" => ("Ad campaign", &[("ad-campaigns.list", r#"{"limit":200}"#)], Some("ad-campaigns.get")),
        "adSetId" => ("Ad set", &[("ad-sets.list", r#"{"limit":200}"#)], Some("ad-sets.get")),
        "adId" => ("Ad", &[("ads.list", r#"{"limit":200}"#)], Some("ads.get")),
        "campaignId" => ("Campaign", &[], Some("campaigns.get")),
        "productId" => ("product", &[("payments.products.list", r#"{"limit":200}"#), ("payments.products.list", r#"{"limit":200,"trash":true}"#)], Some("payments.products.get")),
        "programId" => ("affiliate program", &[("affiliate-programs.list", "{}")], None),
        "accountId" => ("social account", &[("social-accounts.list", "{}")], None),
        "sourceId" => ("review source", &[("review-sources.list", "{}")], None),
        "competitorId" => ("competitor", &[("reputation.competitors.list", "{}")], None),
        "postId" => ("social post", &[], Some("campaigns.get")),
        "stepId" => ("step", &[], None),
        "triggerId" => ("trigger", &[], None),
        "contactId" => ("Contact", &[], None),
        "affiliateId" => ("Affiliate", &[], None),
        "userId" | "ownerId" => ("User", &[], None),
        CLIENT_BREAKDOWN => ("Sub-account", &[], None),
        _ => return None,
    };
    Some(Thing { word, lists, one })
}

fn sentence(code: &str) -> String {
    let words = code.replace(['.', '_', '-'], " ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

fn words_of(language: &str, field: &str, value: &str) -> Option<String> {
    let known = WORDS.iter().find(|(f, _)| *f == field).and_then(|(_, words)| words.iter().find(|(v, _)| *v == value));
    if let Some((_, known)) = known {
        return Some(said(language, known));
    }
    match (field, value) {
        ("status", "no-show") => Some(said(language, "No-show")),
        ("step", n) if n.bytes().all(|b| b.is_ascii_digit()) => Some(format!("{} {n}", said(language, "Step"))),
        (field, "true" | "false") if !FIELDS.iter().any(|(known, _)| *known == field) => Some(said(language, if value == "true" { "Yes" } else { "No" })),
        _ if CODED.contains(&field) && CODE.is_match(value) => Some(said(language, &sentence(value))),
        _ => None,
    }
}

pub fn none_words(language: &str, def: &OrderedMetricDefinition, field: &str) -> String {
    let given = def.none_names.as_ref().and_then(|m| m.get(field)).map(String::as_str);
    said(language, given.unwrap_or(if ["userId", "ownerId"].contains(&field) { "Unassigned" } else if SOURCES.contains(&field) { "No source" } else { "None" }))
}

pub fn field_words(def: &OrderedMetricDefinition, field: &str) -> String {
    if let Some(given) = def.breakdown_names.as_ref().and_then(|m| m.get(field)) {
        return given.clone();
    }
    if let Some((_, words)) = FIELDS.iter().find(|(f, _)| *f == field) {
        return (*words).to_owned();
    }
    let mut out = String::new();
    for c in field.strip_suffix("Id").unwrap_or(field).chars() {
        if c.is_uppercase() {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    sentence(&out)
}

pub async fn column_words(reader: &Reader, place: &Place, def: &OrderedMetricDefinition, field: &str) -> Result<String, Error> {
    if let (MetricSource::Records(src), false) = (&def.source, def.breakdowns.iter().any(|b| b == field)) {
        let fields = load_fields(&reader.db, place, Some(&src.kind), LoadFields::default()).await?;
        if let Some(custom) = fields.iter().find(|f| f.key == field) {
            return Ok(custom.name.clone());
        }
    }
    Ok(said(reader.language(std::slice::from_ref(place)).await?, &field_words(def, field)))
}

fn collect(data: &Value, into: &mut Names) {
    match data {
        Value::Array(items) => items.iter().for_each(|item| collect(item, into)),
        Value::Object(item) => {
            let said = |key: &str| item.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            if let Some(name) = said("name").or_else(|| said("number")) {
                for id in ["id", "formId"].iter().filter_map(|key| said(key)) {
                    into.entry(id.to_owned()).or_insert_with(|| name.to_owned());
                }
            }
            item.values().filter(|v| v.is_array() || v.is_object()).for_each(|v| collect(v, into));
        }
        _ => {}
    }
}

struct Found {
    names: Names,
    refused: bool,
}

async fn listed(reader: &Reader, place: &Place, tool: &str, input: &str) -> Result<Arc<Memo>, Error> {
    let key = format!("names|{}|{tool}|{input}", place.sub_account_id);
    if let Some(memo) = reader.memo(&key) {
        return Ok(memo);
    }
    let mut names = Names::new();
    let mut ask: Value = serde_json::from_str(input).unwrap_or_else(|_| json!({}));
    for _ in 0..MOST_PAGES {
        let read = reader.access.lookup(tool, ask.clone(), Some(place)).await?;
        let Some(data) = read.data() else { return Ok(reader.keep(&key, Memo::Names(None))) };
        collect(data, &mut names);
        let Some(cursor) = data.get("cursor").and_then(Value::as_str) else { break };
        ask["cursor"] = json!(cursor);
    }
    Ok(reader.keep(&key, Memo::Names(Some(names))))
}

async fn looked_up(reader: &Reader, place: &Place, thing: &Thing, ids: &[String], found: &mut Found) -> Result<(), Error> {
    let missing = |found: &Found| ids.iter().filter(|id| !found.names.contains_key(*id)).cloned().collect::<Vec<_>>();
    for (tool, input) in thing.lists {
        if missing(found).is_empty() {
            return Ok(());
        }
        match &*listed(reader, place, tool, input).await? {
            Memo::Names(Some(names)) => {
                for id in missing(found) {
                    if let Some(name) = names.get(&id) {
                        found.names.insert(id, name.clone());
                    }
                }
            }
            _ => found.refused = true,
        }
    }
    let Some(tool) = thing.one else { return Ok(()) };
    for id in missing(found).into_iter().take(MOST_READ_ONE_BY_ONE) {
        let read = reader.access.lookup(tool, json!({ "id": id }), Some(place)).await?;
        match read.data() {
            Some(data) => {
                if let Some(name) = data.get("name").and_then(Value::as_str).filter(|name| !name.trim().is_empty()) {
                    found.names.insert(id, name.to_owned());
                }
            }
            None => found.refused |= read.into_result().is_err_and(|e| e.code != ErrorCode::NotFound),
        }
    }
    Ok(())
}

async fn records_named(reader: &Reader, place: &Place, language: &str, word: &str, ids: &[String], found: &mut Found) -> Result<(), Error> {
    let visibility = reader.visibility_in(place).await?;
    let Some(ctx) = reader.access.seen_with(&visibility, place) else { return Ok(()) };
    for (id, named) in named_records(&ctx, place, ids).await? {
        if named.seen {
            found.names.insert(id, named.name.unwrap_or_else(|| say(language, "{thing} with no name", &[("thing", &said(language, word))])));
        } else {
            found.refused = true;
        }
    }
    Ok(())
}

async fn inside_workflows(reader: &Reader, place: &Place, field: &str, ids: &[String], found: &mut Found) -> Result<(), Error> {
    let (list, fact) = if field == "stepId" { ("steps", "workflow-step-error") } else { ("triggers", "workflow-enrollment") };
    let held = rows(
        &reader.db,
        "SELECT DISTINCT dims->>$4 AS id, dims->>'workflowId' AS workflow FROM metric_facts
          WHERE sub_account_id = $1 AND account_id = $2 AND metric = $3 AND dims->>$4 = ANY ($5::text[]) AND dims->>'workflowId' IS NOT NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(fact), text(field), Param::array(ids)],
    )
    .await?;
    let workflows: IndexSet<String> = held.iter().map(|r| r.string("workflow")).collect();
    for workflow in workflows.into_iter().take(MOST_READ_ONE_BY_ONE) {
        let read = reader.access.lookup("workflows.get", json!({ "id": workflow }), Some(place)).await?;
        let Some(data) = read.data() else {
            found.refused |= read.into_result().is_err_and(|e| e.code != ErrorCode::NotFound);
            continue;
        };
        for part in data["draft"][list].as_array().into_iter().flatten() {
            let said = |key: &str| part.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            let (Some(id), Some(name)) = (said("id"), said("name").map(str::to_owned).or_else(|| said("kind").map(sentence))) else { continue };
            if held.iter().any(|r| r.string("id") == id && r.string("workflow") == workflow) {
                found.names.entry(id.to_owned()).or_insert_with(|| format!("{name} ({})", data["name"].as_str().unwrap_or("")));
            }
        }
    }
    Ok(())
}

async fn names_for(reader: &Reader, places: &[Place], language: &str, field: &str, thing: &Thing, ids: &[String]) -> Result<Found, Error> {
    let mut found = Found { names: Names::new(), refused: false };
    let account = places.first().map(|p| p.account_id.clone()).unwrap_or_default();
    let table = match field {
        "userId" | "ownerId" if reader.only_contact.is_some() => {
            found.refused = true;
            return Ok(found);
        }
        "userId" | "ownerId" => Some("SELECT id, name FROM users WHERE account_id = $1 AND id::text = ANY ($2::text[])"),
        CLIENT_BREAKDOWN => Some("SELECT id, name FROM sub_accounts WHERE account_id = $1 AND id::text = ANY ($2::text[])"),
        _ => None,
    };
    if let Some(sql) = table {
        for row in rows(&reader.db, sql, &[text(&account), Param::array(ids)]).await? {
            found.names.insert(row.string("id"), row.string("name"));
        }
        return Ok(found);
    }
    for place in places {
        let missing: Vec<String> = ids.iter().filter(|id| !found.names.contains_key(*id)).cloned().collect();
        if missing.is_empty() {
            break;
        }
        match field {
            "contactId" | "affiliateId" => records_named(reader, place, language, thing.word, &missing, &mut found).await?,
            "stepId" | "triggerId" => inside_workflows(reader, place, field, &missing, &mut found).await?,
            _ => looked_up(reader, place, thing, &missing, &mut found).await?,
        }
    }
    Ok(found)
}

fn unnamed(language: &str, thing: &Thing, refused: bool) -> String {
    let word = said(language, thing.word);
    let some = if word.starts_with(['a', 'A']) { "An" } else { "A" };
    let (words, thing) = match thing.word {
        "pipeline" | "stage" => ("A deleted or hidden {thing}", word),
        _ if !refused => ("A deleted {thing}", word),
        _ => ("{thing} you can't see", if language == "en" { format!("{some} {word}") } else { word }),
    };
    say(language, words, &[("thing", &thing)])
}

fn parts_of<'a>(field: &str, value: &'a str) -> Vec<&'a str> {
    if field == "stagesEntered" { value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect() } else { vec![value] }
}

pub async fn name_rows(reader: &Reader, places: &[Place], def: &OrderedMetricDefinition, answer: &mut Value) -> Result<(), Error> {
    let Some(rows) = answer.get_mut("rows").and_then(Value::as_array_mut).filter(|rows| !rows.is_empty()) else { return Ok(()) };
    let values = |field: &str, rows: &[Value]| -> IndexSet<String> { rows.iter().filter_map(|r| r["key"][field].as_str()).flat_map(|v| parts_of(field, v)).map(str::to_owned).collect() };
    let fields: Vec<String> = rows[0]["key"].as_object().map(|key| key.keys().cloned().collect()).unwrap_or_default();
    let within = values(CLIENT_BREAKDOWN, rows);
    let language = reader.language(places).await?;
    let places: Vec<Place> = places.iter().filter(|p| within.is_empty() || within.contains(&p.sub_account_id)).cloned().collect();
    let mut named: HashMap<&str, Names> = HashMap::new();
    for field in &fields {
        let Some(thing) = thing(field) else { continue };
        let ids: Vec<String> = values(field, rows).into_iter().collect();
        if ids.is_empty() {
            continue;
        }
        let mut found = names_for(reader, &places, language, field, &thing, &ids).await?;
        let word = unnamed(language, &thing, found.refused);
        let mut nameless = 0;
        for id in ids {
            found.names.entry(id).or_insert_with(|| {
                nameless += 1;
                if nameless == 1 { word.clone() } else { format!("{word} ({nameless})") }
            });
        }
        named.insert(field, found.names);
    }
    for row in rows {
        let mut names = Map::new();
        for field in &fields {
            let name = match (row["key"][field].as_str(), named.get(field.as_str())) {
                (None, _) => none_words(language, def, field),
                (Some(value), Some(found)) => parts_of(field, value).iter().filter_map(|id| found.get(*id).cloned()).collect::<Vec<_>>().join(", "),
                (Some(value), None) => words_of(language, field, value).unwrap_or_else(|| value.to_owned()),
            };
            names.insert(field.clone(), json!(name));
        }
        row["names"] = Value::Object(names);
    }
    Ok(())
}

pub fn row_names(row: &Value) -> Vec<String> {
    row.get("names").and_then(Value::as_object).map(|names| names.values().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}
