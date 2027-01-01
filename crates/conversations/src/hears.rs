// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::iso_ms;
use madops_base::record::state::find_records;
use madops_base::record::{Place, Told, acting_user, users_who_see, who_is_told};
use madops_base::tenant::{Principal, PrincipalKind};
use serde_json::{Value, json};

use crate::calls::call_tool;
use crate::store::{MODULE, message_sight_sql};
use crate::tools::channels::channel_account_row;
use crate::util::{Row, id_of, ms, one_of, p, place_params, rows_of, s, text};
use crate::widget::widget_of;

pub const ANSWERING: &str = "live-ai-agents.answering.get";
const MOST_TOLD: usize = 100;

pub async fn person_at(db: &Db, place: &Place, conversation_id: &str) -> Result<Option<i64>, Error> {
    let mut params = place_params(place);
    params.push(p(conversation_id));
    let person = one_of(
        db,
        &format!(
            "SELECT max(coalesce((o.call ->> 'answeredAt')::timestamptz, o.at)) AS at FROM messages o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.conversation_id = $3 AND o.direction = 'outbound' AND o.deleted_at IS NULL AND {} AND NOT {} AND o.call ->> 'byAiAgent' IS DISTINCT FROM 'true'
                AND (o.author_kind = 'business-app' OR {})",
            crate::waiting::talked("o"),
            crate::waiting::by_itself("o"),
            madops_base::tenant::is_the_team_sql("o.author_kind")
        ),
        &params,
    )
    .await?;
    Ok(person.as_ref().and_then(|r| ms(r, "at")))
}

pub async fn answering(ctx: &Ctx, db: &Db, place: &Place, mut ask: Value) -> Result<Value, Error> {
    if let Some(conversation_id) = ask["conversationId"].as_str()
        && let Some(at) = person_at(db, place, conversation_id).await?
    {
        ask["personAt"] = json!(iso_ms(at));
    }
    match call_tool(ctx, ANSWERING, ask, None).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(Value::Null),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn rules_of(widget: &Row) -> Value {
    let settings = widget_of(widget);
    json!({ "agentMode": settings.get("agentMode"), "officeHours": settings.get("officeHours") })
}

async fn who_answers(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, from: &str) -> Result<Value, Error> {
    let channel = s(conversation, "channel");
    let accounts = match text(conversation, "channel_account_id") {
        Some(id) => vec![id],
        None if channel == "email" => {
            rows_of(db, "SELECT id FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = 'email' AND deleted_at IS NULL", &place_params(place)).await?.iter().map(id_of).collect()
        }
        None => Vec::new(),
    };
    let mut ask = json!({ "conversationId": id_of(conversation), "contactId": s(conversation, "contact_id"), "channel": channel, "channelAccountIds": accounts });
    if let (true, Some(widget)) = (channel == "live-chat", accounts.first()) {
        ask["chat"] = json!(from);
        ask["widget"] = rules_of(&channel_account_row(db, place, widget, false).await?);
    }
    answering(ctx, db, place, ask).await
}

async fn people_of(db: &Db, place: &Place, conversation: &Row) -> Result<(Vec<String>, Option<String>, Option<String>), Error> {
    let contact_id = s(conversation, "contact_id");
    let found = find_records(db, place, std::slice::from_ref(&contact_id), false).await?;
    let Some(contact) = found.get(&contact_id) else { return Ok((Vec::new(), None, None)) };
    let may_open = users_who_see(db, place, MODULE, contact.owner_id.as_deref(), &contact.follower_ids).await?;
    let assignee = text(conversation, "assignee_id").filter(|id| may_open.contains(id));
    let owner = contact.owner_id.clone().filter(|id| may_open.contains(id));
    Ok((may_open, assignee, owner))
}

pub async fn who_is_asked(db: &Db, place: &Place, conversation: &Row, named: Option<String>, team: bool) -> Result<Told, Error> {
    let (mut may_open, assignee, owner) = people_of(db, place, conversation).await?;
    may_open.truncate(MOST_TOLD);
    let whose = named.filter(|id| may_open.contains(id)).or(assignee).or(owner).filter(|_| !team);
    who_is_told(db, place, &may_open, whose.as_slice()).await
}

async fn who_open(ctx: &Ctx, db: &Db, place: &Place, may: &[String], message_id: &str) -> Result<Vec<String>, Error> {
    let mut params = place_params(place);
    params.push(p(message_id));
    let mut each = Vec::new();
    for id in may {
        let mut reader = ctx.clone();
        reader.tenant.principal = Principal::new(PrincipalKind::User, id.as_str());
        let sight = message_sight_sql(&reader, place, &mut params).await?;
        params.push(p(id.as_str()));
        each.push(format!("SELECT ${}::text AS id WHERE EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = $3 AND {sight})", params.len()));
    }
    if each.is_empty() {
        return Ok(Vec::new());
    }
    Ok(rows_of(db, &each.join(" UNION ALL "), &params).await?.iter().map(id_of).collect())
}

pub async fn who_hears(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, from: Option<&str>, private: Option<&str>) -> Result<Told, Error> {
    let (mut may_open, assignee, owner) = people_of(db, place, conversation).await?;
    if let Some(message_id) = private {
        return Ok(Told { theirs: who_open(ctx, db, place, &may_open, message_id).await?, others: Vec::new() });
    }
    if let Some(from) = from {
        let now = who_answers(ctx, db, place, conversation, from).await?;
        if now["waitingSince"].is_string() || (assignee.is_none() && now["answering"] == true) {
            return Ok(Told::default());
        }
    }
    may_open.truncate(MOST_TOLD);
    let mut told = who_is_told(db, place, &may_open, assignee.or(owner).as_slice()).await?;
    let me = acting_user(&ctx.tenant);
    for list in [&mut told.theirs, &mut told.others] {
        list.retain(|id| Some(id) != me.as_ref());
    }
    Ok(told)
}
