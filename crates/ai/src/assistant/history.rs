// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::stringify;
use serde_json::{Value, json};

use crate::assistant::cards::card_stands;
use crate::items::{AiPlace, Item, NewItem, create_item, list_items};
use crate::ports::ModelMessage;

const WORK: &str = "chat-work";

#[derive(Default)]
pub struct Past {
    pub messages: Vec<ModelMessage>,
    pub untrusted: Vec<String>,
    told: BTreeMap<String, i64>,
}

impl Past {
    pub fn cards_now(&self, cards: &[Item], waiting: bool) -> Option<String> {
        let lines: Vec<String> = cards
            .iter()
            .filter_map(|card| {
                if card.version != self.told.get(&card.id).copied().unwrap_or(1) {
                    return Some(stringify(&Value::Object(card_stands(&card.id, &card.data))));
                }
                (waiting && card.data["status"] == "open").then(|| stringify(&json!({ "cardId": card.id, "waiting": "It still waits for the User.", "card": card.data["summary"] })))
            })
            .collect();
        (!lines.is_empty()).then(|| format!("<cards>\n{}\n</cards>", lines.join("\n")))
    }

    pub fn file_bytes(&self) -> f64 {
        self.messages.iter().flat_map(|m| &m.files).map(|f| crate::assistant::prompt::base64_bytes(&f.content_base64)).sum()
    }
}

pub async fn keep(ctx: &Ctx, answer: &Item, messages: &[ModelMessage], untrusted: &[String], cards: &[Item]) -> Result<(), Error> {
    let told: BTreeMap<&str, i64> = cards.iter().map(|card| (card.id.as_str(), card.version)).collect();
    let data = json!({ "answerId": answer.id, "messages": messages, "untrusted": untrusted, "cards": told });
    create_item(ctx, NewItem { kind: WORK, user_id: answer.user_id.clone(), parent_id: answer.parent_id.clone(), data, ..NewItem::default() }, true).await?;
    Ok(())
}

pub async fn past(db: &Db, place: &AiPlace, chat_id: &str, history: &[Item]) -> Result<Past, Error> {
    let work = list_items(db, place, WORK, "parent_id = $4", &[Param::from(chat_id)]).await?;
    let known: HashSet<&str> = work.iter().filter_map(|w| w.text("answerId")).collect();
    let mut past = Past::default();
    for message in history {
        for stretch in work.iter().filter(|w| w.text("answerId") == Some(message.id.as_str())) {
            past.messages.extend(serde_json::from_value::<Vec<ModelMessage>>(stretch.data["messages"].clone())?);
            past.untrusted.extend(stretch.data["untrusted"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
            past.told.extend(serde_json::from_value::<BTreeMap<String, i64>>(stretch.data["cards"].clone())?);
        }
        let text = message.text("text").unwrap_or_default();
        let asked = message.data["role"] == "user";
        if !text.is_empty() && message.data["status"] != "working" && !(asked && message.text("answerId").is_some_and(|id| known.contains(id))) {
            past.messages.push(ModelMessage::new(if asked { "user" } else { "assistant" }, text));
        }
    }
    past.untrusted.sort();
    past.untrusted.dedup();
    Ok(past)
}
