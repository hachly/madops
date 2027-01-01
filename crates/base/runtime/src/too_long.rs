// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::db::{Database, DbError};
use madops_base_core::error::{Error, ToolError};
use madops_base_core::params;
use madops_base_core::secrets::{MAX_ANSWER_BYTES, MAX_VALUE_BYTES, TOO_LONG};
use regex::Regex;
use serde_json::Value;

const CHECK_VIOLATION: &str = "23514";
const PLAINLY: &str = "This is too long.";
static LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\b(?:char_)?length\((?:btrim\()?\(?"?(\w+)"?\)?(?:::text)?\)* <= (\d+)"#).expect("the limit's pattern"));

pub(crate) async fn refusal(database: Option<&Database>, input: &Value, error: Error) -> Error {
    let too_long = match (&error, database) {
        (Error::Db(refused), Some(database)) if refused.code() == Some(CHECK_VIOLATION) => said(database, input, refused).await.ok().flatten(),
        (Error::Other(message), _) if message == TOO_LONG => {
            let mut texts = Vec::new();
            longer(input, 10_000, "", &mut texts);
            texts.into_iter().max_by_key(|(length, _)| *length).map(|(_, path)| ToolError::invalid(PLAINLY).with_field(path, PLAINLY))
        }
        _ => None,
    };
    too_long.map_or(error, Into::into)
}

pub(crate) fn most_kept(input: &Value) -> usize {
    let mut texts = Vec::new();
    longer(input, 20_000, "", &mut texts);
    if texts.is_empty() { MAX_ANSWER_BYTES } else { MAX_VALUE_BYTES }
}

pub(crate) fn plainly(error: Error) -> Error {
    match &error {
        Error::Other(message) if message == TOO_LONG => ToolError::invalid(PLAINLY).into(),
        _ => error,
    }
}

async fn said(database: &Database, input: &Value, refused: &DbError) -> Result<Option<ToolError>, Error> {
    let (Some(table), Some(constraint)) = (refused.table().map(str::to_owned), refused.constraint().map(str::to_owned)) else { return Ok(None) };
    let name = table.clone();
    let rule = database
        .system(|db| async move {
            Ok(db.query_opt("SELECT pg_get_constraintdef(oid) AS rule FROM pg_constraint WHERE conname = $1 AND conrelid = to_regclass($2)", params![constraint, name]).await?.map(|r| r.string("rule")))
        })
        .await?;
    let rule = rule.unwrap_or_default();
    Ok(LIMIT.captures_iter(&rule).find_map(|limit| {
        let (column, most) = (limit[1].replace('_', ""), limit[2].parse::<usize>().ok()?);
        let mut texts = Vec::new();
        longer(input, most / 2, "", &mut texts);
        let over = |(length, _): &&(usize, String)| *length > most;
        let own = |(_, path): &&(usize, String)| path.rsplit('.').find(|part| part.parse::<usize>().is_err()).is_some_and(|key| key.eq_ignore_ascii_case(&column));
        let Some((_, path)) = texts.iter().filter(over).find(own).or_else(|| texts.iter().find(over)) else {
            return texts.iter().find(own).map(|(_, path)| ToolError::invalid(PLAINLY).with_field(path.clone(), PLAINLY));
        };
        let what = if column == "body" { table.rsplit(['_', '.']).next()?.to_owned() } else { limit[1].replace('_', " ") };
        let message = format!("{}{} can have up to {} characters.", what[..1].to_uppercase(), &what[1..], grouped(most));
        Some(ToolError::invalid(message.clone()).with_field(path.clone(), message))
    }))
}

fn longer(value: &Value, most: usize, at: &str, texts: &mut Vec<(usize, String)>) {
    let below = |key: &str| if at.is_empty() { key.to_owned() } else { format!("{at}.{key}") };
    match value {
        Value::String(text) if text.chars().count() > most => texts.push((text.chars().count(), at.to_owned())),
        Value::Array(items) => items.iter().enumerate().for_each(|(i, item)| longer(item, most, &below(&i.to_string()), texts)),
        Value::Object(fields) => fields.iter().for_each(|(key, field)| longer(field, most, &below(key), texts)),
        _ => {}
    }
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let first = digits.len() % 3;
    let (head, rest) = digits.split_at(first);
    let parts = rest.as_bytes().chunks(3).map(|three| String::from_utf8_lossy(three).into_owned());
    (!head.is_empty()).then(|| head.to_owned()).into_iter().chain(parts).collect::<Vec<_>>().join(",")
}
