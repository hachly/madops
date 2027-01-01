// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::json::JsonObject;
use madops_base::record::merge_fields::merge_text;
use madops_base::seams::networks::str as text;
use regex::Regex;
use serde_json::{Value, json};

const TEXT_PIECE: usize = 2000;
const TEXT_PIECES: usize = 100;
const LONGEST_CHOICE: usize = 100;

const KINDS: [(&str, &str); 11] = [
    ("title", "text"),
    ("rich_text", "text"),
    ("number", "number"),
    ("date", "date"),
    ("select", "choice"),
    ("status", "choice"),
    ("multi_select", "choices"),
    ("email", "email"),
    ("phone_number", "phone"),
    ("url", "link"),
    ("checkbox", "checkbox"),
];
pub const CALLED: [&str; 9] = ["text", "number", "date", "choice", "choices", "email", "phone", "link", "checkbox"];

pub struct Problem {
    pub index: usize,
    pub message: String,
    pub setup: bool,
}

pub struct Column {
    pub id: String,
    pub name: String,
    kind: String,
    choices: Vec<String>,
}

impl Column {
    fn read(name: &str, found: &Value) -> Option<Self> {
        let kind = text(&found["type"])?.to_owned();
        let choices = found[&kind]["options"].as_array().into_iter().flatten().filter_map(|one| text(&one["name"])).map(str::to_owned).collect();
        Some(Self { id: text(&found["id"])?.to_owned(), name: name.to_owned(), kind, choices })
    }

    fn called(&self) -> Option<&'static str> {
        KINDS.iter().find(|(kind, _)| *kind == self.kind).map(|(_, called)| *called)
    }

    pub fn is_title(&self) -> bool {
        self.kind == "title"
    }

    pub fn out(&self) -> Option<Value> {
        Some(json!({"id": self.id, "name": self.name, "type": self.called()?, "title": self.is_title(), "choices": self.choices, "newChoices": matches!(self.kind.as_str(), "select" | "multi_select")}))
    }

    fn filled(&self, value: &Value) -> Result<Option<Value>, String> {
        let said = merge_text(value, None).unwrap_or_default();
        let said = said.trim();
        if said.is_empty() {
            return Ok(None);
        }
        let not = |what: &str| format!("\"{}\" is not {what}, which the column \"{}\" in Notion takes.", short(said), self.name);
        let up_to = |longest: usize| if said.chars().count() > longest { Err(format!("The value for the column \"{}\" is longer than the {longest} characters Notion takes.", self.name)) } else { Ok(said) };
        let shaped = match self.kind.as_str() {
            "title" | "rich_text" => json!(pieces(said).map(|piece| json!({"type": "text", "text": {"content": piece}})).take(TEXT_PIECES).collect::<Vec<_>>()),
            "number" => json!(number(value, said).ok_or_else(|| not("a number"))?),
            "date" => json!({"start": date(said).ok_or_else(|| not("a date"))?}),
            "select" => json!({"name": self.choice(said)?}),
            "multi_select" => {
                let chosen = said.split([',', '\n']).map(str::trim).filter(|one| !one.is_empty()).map(|one| Ok(json!({"name": self.choice(one)?})));
                json!(chosen.collect::<Result<Vec<_>, String>>()?)
            }
            "status" => match self.known(said) {
                Some(known) => json!({"name": known}),
                None => return Err(format!("\"{}\" is not a choice of the column \"{}\" in Notion, which has {}.", short(said), self.name, self.choices.join(", "))),
            },
            "email" | "phone_number" => json!(up_to(200)?),
            "url" => json!(up_to(2000)?),
            "checkbox" => json!(ticked(said).ok_or_else(|| not("yes or no"))?),
            _ => return Ok(None),
        };
        Ok(Some(json!({self.kind.as_str(): shaped})))
    }

    fn known(&self, said: &str) -> Option<&str> {
        let same = |one: &&String| one.to_lowercase() == said.to_lowercase();
        self.choices.iter().find(|one| *one == said).or_else(|| self.choices.iter().find(same)).map(String::as_str)
    }

    fn choice(&self, said: &str) -> Result<String, String> {
        let new = self.known(said).map_or_else(|| said.replace(',', ""), str::to_owned);
        if new.chars().count() > LONGEST_CHOICE {
            return Err(format!("\"{}\" is too long to be a choice of the column \"{}\" in Notion.", short(said), self.name));
        }
        Ok(new)
    }
}

pub fn read(source: &Value) -> Vec<Column> {
    source["properties"].as_object().into_iter().flatten().filter_map(|(name, found)| Column::read(name, found)).collect()
}

fn short(said: &str) -> String {
    if said.chars().count() > 60 { format!("{}…", said.chars().take(60).collect::<String>()) } else { said.to_owned() }
}

fn pieces(said: &str) -> impl Iterator<Item = String> {
    let mut out = vec![String::new()];
    let mut length = 0;
    for c in said.chars() {
        if length + c.len_utf16() > TEXT_PIECE {
            out.push(String::new());
            length = 0;
        }
        length += c.len_utf16();
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out.into_iter()
}

static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([-+]?)\s*(?:\p{Sc}|[A-Z]{1,3}\p{Sc}|[A-Z]{3})?\s*([-+]?)(\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+(?:\.\d+)?|\.\d+)\s*(?:\p{Sc}|[A-Z]{3})?$").expect("a fixed pattern"));

fn number(value: &Value, said: &str) -> Option<f64> {
    if let Some(number) = value.as_f64() {
        return Some(number);
    }
    if let Some(micros) = value["amountMicros"].as_f64() {
        return Some(micros / 1_000_000.0);
    }
    let found = NUMBER.captures(said)?;
    let size: f64 = found[3].replace(',', "").parse().ok()?;
    Some(if &found[1] == "-" || &found[2] == "-" { -size } else { size })
}

static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}-\d{2}-\d{2})(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(Z|[+-]\d{2}:?\d{2})?)?$").expect("a fixed pattern"));

fn date(said: &str) -> Option<String> {
    let found = DAY.captures(said)?;
    chrono::NaiveDate::parse_from_str(&found[1], "%Y-%m-%d").ok()?;
    Some(if found.get(2).is_some() { said.replacen(' ', "T", 1) } else { found[1].to_owned() })
}

fn ticked(said: &str) -> Option<bool> {
    match said.to_lowercase().as_str() {
        "yes" | "true" | "1" | "on" => Some(true),
        "no" | "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

fn find<'a>(columns: &'a [Column], asked: &Value, database: &str) -> Result<&'a Column, String> {
    let name = asked["name"].as_str().unwrap_or_default();
    let by_id = asked["id"].as_str().and_then(|id| columns.iter().find(|one| one.id == id));
    let found = match by_id {
        Some(found) if found.name != name => return Err(format!("The column \"{name}\" is now called \"{}\" in Notion. Choose it again in this step.", found.name)),
        Some(found) => found,
        None => columns
            .iter()
            .find(|one| one.name == name)
            .ok_or_else(|| format!("The column \"{name}\" is not in the Notion database \"{database}\" any more: it was removed or renamed. Choose another column in this step."))?,
    };
    if found.called().is_none() {
        return Err(format!("The column \"{name}\" in Notion now holds something a step cannot fill in. Choose another column in this step."));
    }
    Ok(found)
}

pub fn fill(columns: &[Column], asked: &Value, database: &str, only_fixed: bool) -> Result<JsonObject, Vec<Problem>> {
    let mut properties = JsonObject::new();
    let mut problems = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (index, one) in asked.as_array().into_iter().flatten().enumerate() {
        let column = match find(columns, one, database) {
            Ok(column) if seen.contains(&column.id.as_str()) => Err(format!("The column \"{}\" is matched twice in this step.", column.name)),
            found => found,
        };
        let column = match column {
            Ok(column) => column,
            Err(message) => {
                problems.push(Problem { index, message, setup: true });
                continue;
            }
        };
        seen.push(&column.id);
        if only_fixed && one["value"].as_str().is_some_and(|value| value.contains("{{")) {
            continue;
        }
        match column.filled(&one["value"]) {
            Ok(Some(value)) => {
                properties.insert(column.id.clone(), value);
            }
            Ok(None) => {}
            Err(message) => problems.push(Problem { index, message, setup: false }),
        }
    }
    if problems.is_empty() { Ok(properties) } else { Err(problems) }
}
