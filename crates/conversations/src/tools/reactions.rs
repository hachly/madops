// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::digest::sha256_hex;
use madops_base::json::same_value;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, contact_sight, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::declared::Done;
use madops_base::seams::declared::conversations::{ChannelProvider, ReactAsk, channel_provider_for};
use madops_base::seams::engine::SEND_LIMIT_CHECK;
use madops_base::seams::relay::handle_of;
use madops_base::shared::js::slice;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::catalogue::{reacts, rules_of};
use crate::deps::deps_of;
use crate::objects::{MESSAGE, change_object};
use crate::schemas::{id, message};
use crate::store::{MODULE, message_out, message_row, visible_message};
use crate::tools::channels::account_key;
use crate::tools::events::message_event;
use crate::tools::messages::{answer_refused, hold_answer};
use crate::util::{Row, get, id_of, js, ms, one_of, p, pv, s, text};

const ASKING: &str = "asking";
pub const REFUSED: &str = "refused";
const TRIED: &str = "tried";
const TRIES_KEPT: usize = 6;

const ASKING_MS: i64 = 30_000;
const TRY: Duration = Duration::from_secs(10);
const WHATSAPP_DAYS: i64 = 30;

fn entries(row: &Row) -> Vec<Value> {
    get(row, "reactions").as_array().cloned().unwrap_or_default()
}

fn entry<'a>(all: &'a [Value], by: &str) -> Option<&'a Value> {
    all.iter().find(|r| r["by"] == by)
}

fn emoji_of<'a>(all: &'a [Value], by: &str) -> Option<&'a str> {
    entry(all, by).and_then(|r| r["emoji"].as_str())
}

async fn keep_entries(db: &Db, place: &Place, id: &str, all: &[Value]) -> Result<(), Error> {
    db.execute(
        "UPDATE messages SET reactions = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id), js(&json!(all))],
    )
    .await?;
    Ok(())
}

pub async fn react(ctx: &Ctx, message_id: &str, by: &str, emoji: Option<&str>) -> Result<bool, Error> {
    write(ctx, message_id, by, emoji, None, vec![], false).await
}

async fn write(ctx: &Ctx, message_id: &str, by: &str, emoji: Option<&str>, refused: Option<&str>, tried: Vec<Value>, asked: bool) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(mut row) = message_row(db, &place, message_id, true).await? else { return Ok(false) };
    let was = entries(&row);
    let own = by == "business";
    let mut next: Vec<Value> = was.iter().filter(|r| r["by"] != by && !(own && (r["by"] == REFUSED || r["by"] == TRIED)) && !(asked && r["by"] == ASKING)).cloned().collect();
    if let Some(emoji) = emoji {
        next.push(json!({ "by": by, "emoji": slice(emoji, 0, Some(32)) }));
    }
    if let Some(refused) = refused {
        next.push(json!({ "by": REFUSED, "emoji": refused }));
    }
    next.extend(tried);
    let said = |all: &[Value]| json!([emoji_of(all, by), emoji_of(all, REFUSED)]);
    if same_value(&said(&next), &said(&was)) {
        if next != was {
            keep_entries(db, &place, message_id, &next).await?;
        }
        return Ok(false);
    }
    row.insert("reactions".into(), json!(was.iter().filter(|r| r["by"] != ASKING && r["by"] != TRIED).collect::<Vec<_>>()));
    let mut set = Map::new();
    set.insert("reactions".into(), json!(next));
    change_object(ctx, db, &place, &MESSAGE, &row, &set).await?;
    message_event(ctx, "conversations.message.reacted", &row, json!({ "messageId": message_id, "contactId": get(&row, "contact_id"), "by": by, "emoji": emoji, "channel": s(&row, "channel") }));
    Ok(true)
}

pub struct Tried {
    pub message_id: String,
    attempt: String,
}

impl Tried {
    fn reference(&self) -> String {
        format!("react:{}:{}", self.message_id, self.attempt)
    }

    pub fn read(reference: Option<&str>) -> Option<Self> {
        let (message_id, attempt) = reference?.strip_prefix("react:")?.split_once(':')?;
        Some(Self { message_id: message_id.to_owned(), attempt: attempt.to_owned() })
    }
}

pub async fn refused_later(ctx: &Ctx, refused: &Tried) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = message_row(db, &place, &refused.message_id, true).await? else { return Ok(false) };
    let mut all = entries(&row);
    if let Some(asking) = all.iter_mut().find(|r| r["by"] == ASKING && r["id"] == refused.attempt.as_str()) {
        asking["refused"] = json!(true);
        keep_entries(db, &place, &refused.message_id, &all).await?;
        return Ok(false);
    }
    let Some(at) = all.iter().position(|r| r["by"] == TRIED && r["id"] == refused.attempt.as_str()) else { return Ok(false) };
    let gone = all.remove(at);
    let tried: Vec<Value> = all.iter().filter(|r| r["by"] == TRIED).cloned().collect();
    if all[at..].iter().any(|r| r["by"] == TRIED) {
        keep_entries(db, &place, &refused.message_id, &all).await?;
        return Ok(false);
    }
    let stands = tried.last().and_then(|r| r["emoji"].as_str()).unwrap_or_default().to_owned();
    write(ctx, &refused.message_id, "business", Some(stands.as_str()).filter(|e| !e.is_empty()), gone["emoji"].as_str(), tried, false).await
}

pub async fn offered(ctx: &Ctx, db: &Db, place: &Place, account: &Row, contact_id: &str, to: Option<&str>) -> Result<Value, Error> {
    let Some((takes, to)) = reacts(&s(account, "channel")).zip(to) else { return Ok(Value::Null) };
    if answer_refused(ctx, db, place, account, contact_id, to).await?.is_some() || !reaches(db, account).await? {
        return Ok(Value::Null);
    }
    Ok(json!({ "emoji": takes.only, "takeBack": takes.take_back }))
}

async fn reaches(db: &Db, account: &Row) -> Result<bool, Error> {
    Ok(handle_of(account_key(db, account).await?.as_deref()).is_none())
}

fn bare(emoji: &str) -> String {
    emoji.replace('\u{fe0f}', "")
}

fn is_emoji(value: &str) -> bool {
    value.chars().count() <= 16 && value.chars().any(|c| !c.is_ascii()) && !value.chars().any(|c| c.is_alphabetic() || c.is_whitespace() || c == ':')
}

async fn ask(provider: Arc<dyn ChannelProvider>, request: ReactAsk, name: String) -> Result<(), String> {
    for _ in 0..2 {
        match tokio::time::timeout(TRY, provider.react(&request)).await {
            Ok(Some(Ok(Done::Ok(_)))) => return Ok(()),
            Ok(Some(Ok(Done::Not(refused)))) => return Err(refused.reason),
            Ok(None) => return Err(format!("{name} takes no reactions from here.")),
            Ok(Some(Err(_))) | Err(_) => {}
        }
    }
    Err(format!("{name} did not answer, so it may or may not show there. Try again."))
}

fn busy() -> Error {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, "Somebody is reacting to this message. Try again.");
    error.retry_after_seconds = Some(1);
    error.into()
}

async fn give(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["messageId"].as_str().unwrap_or_default().to_owned();
    let emoji = input["emoji"].as_str().map(str::to_owned);
    let row = visible_message(&ctx, db, &place, &id, true).await?;
    let channel = s(&row, "channel");
    let name = rules_of(&channel).map_or_else(|| channel.clone(), |r| r.name.clone());
    let theirs = s(&row, "direction") == "inbound" && s(&row, "kind") == "message" && get(&row, "social_comment").is_null() && get(&row, "unsent_at").is_null();
    let (Some(takes), Some(on), Some(person)) = (reacts(&channel).filter(|_| theirs), text(&row, "external_id"), text(&row, "from_address")) else {
        return Err(invalid("messageId", "Only a direct message from the Contact on Instagram, Messenger, WhatsApp or Telegram takes a reaction.").into());
    };
    match &emoji {
        None if !takes.take_back => return Err(invalid("emoji", format!("{name} takes no reaction back. Choose another one instead.")).into()),
        Some(emoji) if !is_emoji(emoji) => return Err(invalid("emoji", "Give one emoji.").into()),
        Some(emoji) if !takes.only.is_empty() && !takes.only.iter().any(|only| bare(only) == bare(emoji)) => {
            return Err(invalid("emoji", format!("{name} takes only these: {}", takes.only.join(" "))).into());
        }
        _ => {}
    }
    let now = deps.now();
    if channel == "whatsapp" && ms(&row, "at").unwrap_or(0) < now - WHATSAPP_DAYS * 86_400_000 {
        return Err(invalid("messageId", format!("WhatsApp takes a reaction only within {WHATSAPP_DAYS} days of the message.")).into());
    }
    let account = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), pv(get(&row, "channel_account_id"))],
    )
    .await?
    .ok_or_else(|| invalid("messageId", format!("The {name} account this came to is gone.")))?;
    if let Some(refused) = answer_refused(&ctx, db, &place, &account, &s(&row, "contact_id"), &person).await? {
        return Err(refused);
    }
    hold_answer(&ctx, db, &place, Some(&account), &s(&row, "contact_id"), &person).await?;
    let provider = if reaches(db, &account).await? && deps.can(&channel, "react").await? {
        channel_provider_for(&deps.providers().await?, &channel, &s(&account, "sub_account_id"))
    } else {
        None
    };
    let Some(provider) = provider else { return Err(invalid("messageId", format!("{} takes no reactions from here.", s(&account, "name"))).into()) };

    let mine = sha256_hex(&format!("{} {}", ctx.tenant.principal.id, ctx.operation_id.as_deref().unwrap_or_default()))[..24].to_owned();
    let attempt = Tried { message_id: id.clone(), attempt: mine.clone() };
    if !ctx.work_went_out() {
        let mut all = entries(&row);
        if entry(&all, ASKING).is_some_and(|a| a["id"] != mine.as_str() && a["until"].as_i64().unwrap_or(0) > now) {
            return Err(busy());
        }
        all.retain(|r| r["by"] != ASKING);
        all.push(json!({ "by": ASKING, "id": mine, "until": now + ASKING_MS }));
        keep_entries(db, &place, &id, &all).await?;
    }
    let request = ReactAsk {
        account: text(&account, "external_id").unwrap_or_else(|| s(&account, "name")),
        person,
        message_id: on,
        emoji: emoji.clone(),
        reference: attempt.reference(),
        key: account_key(db, &account).await?,
    };
    let said: Result<(), String> = ctx
        .outside_result(move |_| ask(provider, request, name), Some(OutsideOptions { limit_seconds: Some(ASKING_MS as u64 / 1000), again: Ok(OutsideAgain::Reads) }))
        .await?;

    let row = message_row(db, &place, &id, true).await?.ok_or_else(not_found)?;
    let asking = entry(&entries(&row), ASKING).cloned();
    if asking.as_ref().is_none_or(|a| a["id"] != mine.as_str()) {
        return Err(busy());
    }
    let said = said.and_then(|()| if asking.is_some_and(|a| a["refused"] == true) { Err("WhatsApp did not take the reaction.".to_owned()) } else { Ok(()) });
    if let Err(why) = said {
        let (place, id) = (place.clone(), id.clone());
        ctx.keep(Box::new(move |db: Db| {
            Box::pin(async move {
                if let Some(row) = message_row(&db, &place, &id, true).await? {
                    let mut all = entries(&row);
                    all.retain(|r| r["by"] != ASKING || r["id"] != mine.as_str());
                    keep_entries(&db, &place, &id, &all).await?;
                }
                Ok(())
            })
        }));
        return Err(invalid("emoji", why).into());
    }
    let all = entries(&row);
    let mut tried: Vec<Value> = all.iter().filter(|r| r["by"] == TRIED).cloned().collect();
    if channel == "whatsapp" {
        if tried.is_empty() {
            tried.push(json!({ "by": TRIED, "id": "", "emoji": emoji_of(&all, "business").unwrap_or_default() }));
        }
        tried.push(json!({ "by": TRIED, "id": attempt.attempt, "emoji": emoji.as_deref().unwrap_or_default() }));
        tried.drain(..tried.len().saturating_sub(TRIES_KEPT));
    }
    let changed = write(&ctx, &id, "business", emoji.as_deref(), None, tried, true).await?;
    let row = message_row(db, &place, &id, false).await?.ok_or_else(not_found)?;
    let out = message_out(db, &place, &row, &contact_sight(&ctx, &place).await?).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "conversations.messages.react",
        title: "React to a message",
        description: "Puts the business's one emoji reaction on a direct message (messageId) the Contact wrote on Instagram, Messenger, WhatsApp or Telegram, changes it, or takes it back with emoji null. The Contact sees it there. It is no answer: the conversation still waits for one. It goes only where a typed answer may go now; reactions in replies of conversations.get says which emoji that Channel takes. When the network refuses, nothing changes here.",
        input: z::object([("messageId", id()), ("emoji", z::string().trim().min(1.0).max(32.0).nullable())]),
        output: message(),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: MODULE, action: RoleAction::Send },
        includes: vec![crate::calls::ADDRESSES, "consent.check", SEND_LIMIT_CHECK],
        consent: true,
        examples: vec![json!({ "messageId": EXAMPLE_ID, "emoji": "\u{2764}\u{fe0f}" }), json!({ "messageId": EXAMPLE_ID, "emoji": null })],
        handler: handler(give),
        ..Tool::default()
    })]
}
