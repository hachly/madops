// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::kinds::standard_values;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::js::{slice, to_lower, trim};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::hears::who_hears;
use crate::objects::{CONVERSATION, MESSAGE, change_object, log_object, update_object};
use crate::schemas::{id, instant, ticket_status};
use crate::store::{NewMessage, TICKETS, everyone_sight_sql, insert_message};
use crate::tickets::{NewTicket, TICKET_COLUMNS, TICKET_KIND, TicketRow, insert_ticket, log_ticket, ticket_on_inbound};
use crate::tools::channels::json_map;
use crate::tools::visitor::member_contact;
use crate::util::{arr, get, id_of, iso_at, ms, num, one_of, p, rows_of, s, text};

fn portal_ticket() -> z::Schema {
    z::object([
        ("id", id()),
        ("subject", z::string()),
        ("status", ticket_status()),
        ("createdAt", instant()),
        ("messages", z::array(z::object([("id", id()), ("body", z::string()), ("direction", z::enumeration(&["inbound", "outbound"])), ("at", instant())]))),
    ])
}

fn place_ids(place: &Place) -> Vec<Param> {
    vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())]
}

async fn portal_out(ctx: &Ctx, db: &Db, place: &Place, list: &[TicketRow]) -> Result<Vec<Value>, Error> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let conversations: Vec<String> = list.iter().map(|t| s(t, "conversation_id")).collect();
    let mut params = place_ids(place);
    params.push(arr(&conversations));
    let everyone = everyone_sight_sql(ctx, place, &mut params).await?;
    let messages = rows_of(
        db,
        &format!(
            "SELECT m.id, m.body, m.direction, m.at, m.conversation_id FROM messages m
      WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = ANY ($3::uuid[]) AND m.kind = 'message' AND m.direction IN ('inbound', 'outbound')
        AND m.deleted_at IS NULL AND {everyone} ORDER BY m.at, m.id"
        ),
        &params,
    )
    .await?;
    Ok(list
        .iter()
        .map(|t| {
            let created = ms(t, "created_at").unwrap_or(0);
            let own: Vec<Value> = messages
                .iter()
                .filter(|m| s(m, "conversation_id") == s(t, "conversation_id") && ms(m, "at").unwrap_or(0) >= created)
                .map(|m| json!({ "id": id_of(m), "body": get(m, "body"), "direction": get(m, "direction"), "at": iso_at(m, "at") }))
                .collect();
            json!({ "id": id_of(t), "subject": get(t, "subject"), "status": get(t, "status"), "createdAt": iso_at(t, "created_at"), "messages": own })
        })
        .collect())
}

async fn email_of(db: &Db, place: &Place, contact_id: &str) -> Result<String, Error> {
    let found = standard_values(db, place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    Ok(found.get(contact_id).and_then(|values| values.get("email")).and_then(Value::as_str).unwrap_or("").to_owned())
}

fn body_of(input: &Value) -> String {
    trim(input.get("body").and_then(Value::as_str).unwrap_or("")).to_owned()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let body = body_of(&input);
    if body.is_empty() {
        return Err(invalid("body", "The message needs text; say what the Ticket is about.").into());
    }
    let contact_id = member_contact(&ctx, db, &place).await?;
    let email = email_of(db, &place, &contact_id).await?;
    let at = deps.now();
    let subject = input.get("subject").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut params = place_ids(&place);
    params.extend([p(new_id()), p(contact_id.as_str())]);
    let made = one_of(
        db,
        "INSERT INTO conversations (sub_account_id, account_id, id, contact_id, channel, channel_account_id, contact_verified, also_matched_contact_ids)
         VALUES ($1, $2, $3, $4, 'email', NULL, true, '{}'::uuid[]) RETURNING *",
        &params,
    )
    .await?
    .ok_or_else(|| Error::other("a new conversation came back empty"))?;
    let ticket = insert_ticket(
        db,
        &place,
        NewTicket { conversation_id: &id_of(&made), contact_id: &contact_id, subject: &subject, priority: "normal", assignee_id: None, mailbox_ids: &[], opened_at: at },
    )
    .await?;
    let message = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: id_of(&made),
            contact_id: contact_id.clone(),
            kind: "message".to_owned(),
            direction: "inbound".to_owned(),
            channel: "email".to_owned(),
            channel_account_id: None,
            from: Some(to_lower(&email)),
            to: Vec::new(),
            subject: Some(subject.clone()),
            body: body.clone(),
            status: "received".to_owned(),
            at: Some(iso_ms(at)),
            author: Some(("member".to_owned(), contact_id.clone())),
            ticket_id: Some(id_of(&ticket)),
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new message came back empty"))?;
    let mut set = Map::new();
    set.insert("last_message_id".into(), json!(id_of(&message)));
    set.insert("last_activity_at".into(), json!(iso_ms(at)));
    set.insert("unread_count".into(), json!(1));
    let conversation = update_object(db, &place, &CONVERSATION, &id_of(&made), &set).await?;
    log_object(&ctx, &CONVERSATION, None, &conversation);
    log_object(&ctx, &MESSAGE, None, &message);
    log_ticket(&ctx, None, &ticket, None);
    let told = who_hears(&ctx, db, &place, &conversation, None, None).await?;
    let notify = json!({ "userIds": told.theirs, "others": told.others, "kind": "message.new", "title": "New Ticket", "body": slice(&subject, 0, Some(140)), "recordId": id_of(&made) });
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TICKET_KIND.to_owned()),
        record_id: Some(id_of(&ticket)),
        ..BusinessEventInput::new(
            "tickets.opened",
            json_map(json!({ "ticketId": id_of(&ticket), "conversationId": id_of(&made), "contactId": contact_id, "status": get(&ticket, "status"), "priority": get(&ticket, "priority"), "assigneeId": get(&ticket, "assignee_id"), "from": "portal", "notify": notify })),
        )
    });
    portal_out(&ctx, db, &place, std::slice::from_ref(&ticket)).await?.into_iter().next().ok_or_else(|| Error::other("a new portal Ticket read back empty"))
}

async fn own_tickets(db: &Db, place: &Place, contact_id: &str, id: Option<&str>) -> Result<Vec<TicketRow>, Error> {
    let mut params = place_ids(place);
    params.extend([p(contact_id), p(id)]);
    rows_of(
        db,
        &format!(
            "SELECT {TICKET_COLUMNS} FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
           JOIN conversations c ON c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.conversation_id
          WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.contact_id = $3 AND ($4::uuid IS NULL OR t.id = $4) AND r.deleted_at IS NULL
            AND (c.contact_verified OR NOT EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id
                                                     AND m.conversation_id = c.id AND m.channel = 'live-chat' AND m.direction = 'inbound'))
          ORDER BY t.created_at DESC, t.id DESC LIMIT 200"
        ),
        &params,
    )
    .await
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_contact(&ctx, db, &place).await?;
    let found = own_tickets(db, &place, &contact_id, None).await?;
    Ok(json!({ "tickets": portal_out(&ctx, db, &place, &found).await? }))
}

async fn own_ticket(db: &Db, place: &Place, id: &str, contact_id: &str) -> Result<TicketRow, Error> {
    own_tickets(db, place, contact_id, Some(id)).await?.into_iter().next().ok_or_else(|| not_found().into())
}

async fn get_ticket(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_contact(&ctx, db, &place).await?;
    let row = own_ticket(db, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), &contact_id).await?;
    portal_out(&ctx, db, &place, std::slice::from_ref(&row)).await?.into_iter().next().ok_or_else(|| not_found().into())
}

#[allow(clippy::too_many_lines)]
async fn reply(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let body = body_of(&input);
    if body.is_empty() {
        return Err(invalid("body", "The reply needs text.").into());
    }
    let contact_id = member_contact(&ctx, db, &place).await?;
    let row = own_ticket(db, &place, input.get("id").and_then(Value::as_str).unwrap_or(""), &contact_id).await?;
    let mut params = place_ids(&place);
    params.push(p(s(&row, "conversation_id")));
    let conversation = one_of(db, "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE", &params).await?;
    let Some(conversation) = conversation else { return Err(not_found().into()) };
    let email = email_of(db, &place, &contact_id).await?;
    let at = deps.now();
    let ticket = ticket_on_inbound(&ctx, db, &place, &id_of(&conversation), at).await?;
    let mut params = place_ids(&place);
    params.push(p(id_of(&conversation)));
    let everyone = everyone_sight_sql(&ctx, &place, &mut params).await?;
    let latest = one_of(
        db,
        &format!(
            "SELECT m.subject FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = 'email' AND m.subject IS NOT NULL AND {everyone} ORDER BY m.at DESC, m.id DESC LIMIT 1"
        ),
        &params,
    )
    .await?;
    let subject = latest.and_then(|m| text(&m, "subject")).unwrap_or_else(|| s(&row, "subject"));
    let ticket_id = ticket.as_ref().filter(|t| matches!(s(t, "status").as_str(), "open" | "waiting")).map(id_of);
    let message = insert_message(
        db,
        &place,
        &NewMessage {
            conversation_id: id_of(&conversation),
            contact_id: contact_id.clone(),
            kind: "message".to_owned(),
            direction: "inbound".to_owned(),
            channel: "email".to_owned(),
            channel_account_id: None,
            from: Some(to_lower(&email)),
            to: Vec::new(),
            subject: Some(if subject.starts_with("Re: ") { subject.clone() } else { format!("Re: {subject}") }),
            body: body.clone(),
            status: "received".to_owned(),
            at: Some(iso_ms(at)),
            author: Some(("member".to_owned(), contact_id.clone())),
            ticket_id,
            ..NewMessage::default()
        },
        ctx.now(),
    )
    .await?
    .ok_or_else(|| Error::other("a new message came back empty"))?;
    let spam = s(&conversation, "status") == "spam";
    let mut set = Map::new();
    set.insert("last_message_id".into(), json!(id_of(&message)));
    set.insert("last_activity_at".into(), json!(iso_ms(at)));
    set.insert("unread_count".into(), z::number_value(num(&conversation, "unread_count") + 1.0));
    set.insert("status".into(), json!(if spam { "spam" } else { "open" }));
    set.insert("snoozed_until".into(), Value::Null);
    let after = change_object(&ctx, db, &place, &CONVERSATION, &conversation, &set).await?;
    log_object(&ctx, &MESSAGE, None, &message);
    if !spam {
        let mut data = Map::new();
        data.insert("messageId".into(), json!(id_of(&message)));
        data.insert("conversationId".into(), json!(id_of(&conversation)));
        data.insert("contactId".into(), json!(contact_id));
        data.insert("channel".into(), json!("email"));
        data.insert("channelAccountId".into(), Value::Null);
        if let Some(at) = iso_at(&message, "at") {
            data.insert("at".into(), json!(at));
        }
        data.insert("body".into(), json!(slice(&body, 0, Some(4000))));
        let told = who_hears(&ctx, db, &place, &after, Some(&email), None).await?;
        data.insert("notify".into(), json!({ "userIds": told.theirs, "others": told.others, "kind": "message.new", "title": "New message", "body": slice(&body, 0, Some(140)), "recordId": id_of(&conversation) }));
        ctx.activity.event(BusinessEventInput {
            record_kind: Some("contact".to_owned()),
            record_id: Some(contact_id.clone()),
            ..BusinessEventInput::new("conversations.message.received", data)
        });
    }
    let shown = ticket.unwrap_or(row);
    portal_out(&ctx, db, &place, std::slice::from_ref(&shown)).await?.into_iter().next().ok_or_else(|| Error::other("a portal Ticket read back empty"))
}

fn member_tool(tool: Tool) -> Tool {
    record_tool(Tool {
        principals: vec![PrincipalKind::Member],
        portal_part: Some("tickets"),
        copy: CopyRule::not_applicable("A Member's own Tickets, not configuration."),
        ..tool
    })
}

fn tickets(action: RoleAction) -> Permission {
    Permission { module: TICKETS, action }
}

pub fn tools() -> Vec<Tool> {
    vec![
        member_tool(Tool {
            name: "portal-tickets.create",
            title: "Open a Ticket in the Client Portal",
            description: "A Member opens a Ticket from the Client Portal with a subject and a message. It opens in a new conversation on their email, so staff answer it from the inbox; replies show on the portal Ticket and reach the Member by email.",
            input: z::object([("subject", z::string().trim().min(1.0).max(200.0)), ("body", z::string().max(20_000.0))]),
            output: portal_ticket(),
            tables: vec!["records", "record_state", "tickets", "conversations", "messages"],
            action_class: ActionClass::Reversible,
            permission: tickets(RoleAction::Create),
            examples: vec![json!({ "subject": "Blender arrived broken", "body": "The jug is cracked." })],
            handler: handler(create),
            ..Tool::default()
        }),
        member_tool(Tool {
            name: "portal-tickets.list",
            title: "List a Member's Tickets",
            description: "The Member's own Tickets in the Client Portal, newest first, each with its messages; never another Contact's, and nothing internal.",
            input: z::object::<[(&str, z::Schema); 0]>([]),
            output: z::object([("tickets", z::array(portal_ticket()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets(RoleAction::View),
            examples: vec![json!({})],
            handler: handler(list),
            ..Tool::default()
        }),
        member_tool(Tool {
            name: "portal-tickets.get",
            title: "Read a Member's Ticket",
            description: "One of the Member's own Tickets in the Client Portal, with its messages. Another Contact's Ticket is not found.",
            input: z::object([("id", id())]),
            output: portal_ticket(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get_ticket),
            ..Tool::default()
        }),
        member_tool(Tool {
            name: "portal-tickets.reply",
            title: "Reply to a Member's Ticket",
            description: "A Member replies to one of their own Tickets from the Client Portal: the reply joins the Ticket's conversation as their message, so staff see it in the inbox, and a Ticket waiting on them (or solved in the last 7 days) opens again. Another Contact's Ticket is not found.",
            input: z::object([("id", id()), ("body", z::string().max(20_000.0))]),
            output: portal_ticket(),
            tables: vec!["tickets", "conversations", "messages", "records", "record_state"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a Member wrote stays written."),
            permission: tickets(RoleAction::Create),
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "It is still broken." })],
            handler: handler(reply),
            ..Tool::default()
        }),
    ]
}
