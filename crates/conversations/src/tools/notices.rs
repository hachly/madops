// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::Platform;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::truthy;
use madops_base::json::iso_ms;
use madops_base::kit::staff_mail::{self, IN_MESSAGE, IN_QUOTE, IN_SUBJECT, MailReader, cut, one_line, user_name, written};
use madops_base::kit::{fix_page, hide_secrets, reader_as};
use madops_base::record::kinds::{kind_spec, record_names};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{Place, contact_sight, db_of, hidden_files, place_of, reads_contacts, record_tool};
use madops_base::shared::HIDDEN_ADDRESS;
use madops_base::shared::email_layout::{EmailBlock, EmailPhoto};
use madops_base::shared::hidden_addresses::{hidden_addresses, hides_any, unseen_addresses_of, with_other_forms};
use madops_base::shared::js::trim;
use madops_base::shared::phone::display_phone;
use madops_base::shared::quoted_mail::own_words;
use madops_base::shared::words::{counted, words};
use madops_base::tenant::{Principal, PrincipalKind, is_the_team_sql};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::deps_of;
use crate::mail_pictures::{Shape, mark_link, picture_link};
use crate::schemas::id;
use crate::store::{MODULE, message_sight_sql, messages_out, sees_contact, visible_conversation};
use crate::tools::messages::name_others;
use crate::tickets::{NO_SUBJECT, ticket_row};
use crate::util::{Row, arr, get, id_of, ms, one_of, p, place_params, rows_of, s, strings, text};
use crate::waiting::{by_itself, talked, went};

const SHOWN: usize = 10;
const PHOTOS: usize = 4;
const SMALLEST_IN_EMAIL: u32 = 200;
const FILE_ROWS: usize = 5;
const REASON: usize = 600;
const FEEDBACK: &str = "feedback";

fn is_comment(message: &Row) -> bool {
    truthy(get(message, "social_comment"))
}

fn channel_said(language: &str, channel: &str, comment: bool) -> String {
    let own = |key: &str| words(language, &format!("server.message.{key}"), &[]);
    match channel {
        "facebook" if comment => "Facebook".to_owned(),
        "facebook" => "Messenger".to_owned(),
        "instagram" => "Instagram".to_owned(),
        "whatsapp" => "WhatsApp".to_owned(),
        "telegram" => "Telegram".to_owned(),
        "tiktok" => "TikTok".to_owned(),
        "sms" | "mms" => own("text"),
        "email" => own("email"),
        "live-chat" => own("chat"),
        _ => String::new(),
    }
}

async fn waiting_messages(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row, ids: &[String]) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.extend([p(id_of(conversation)), arr(ids)]);
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    rows_of(
        db,
        &format!(
            "SELECT m.* FROM messages m JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id
              WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.id = ANY ($4::uuid[]) AND m.direction = 'inbound'
                AND m.deleted_at IS NULL AND m.unsent_at IS NULL AND {sight}
                AND m.created_at > coalesce(c.read_at, '-infinity'::timestamptz)
                AND NOT EXISTS (SELECT 1 FROM messages o WHERE o.sub_account_id = m.sub_account_id AND o.account_id = m.account_id AND o.conversation_id = m.conversation_id
                  AND o.direction = 'outbound' AND o.deleted_at IS NULL AND (o.author_kind = 'business-app' OR {}) AND o.call ->> 'byAiAgent' IS DISTINCT FROM 'true' AND NOT {} AND {} AND {}
                  AND coalesce((o.call ->> 'answeredAt')::timestamptz, o.at) > m.created_at)
              ORDER BY m.at, m.id",
            is_the_team_sql("o.author_kind"),
            by_itself("o"),
            talked("o"),
            went("o")
        ),
        &params,
    )
    .await
}

fn answered(language: &str, about: &Value, comment: bool) -> (Option<String>, Option<String>) {
    let said = |key: &str| Some(words(language, &format!("server.message.{key}"), &[]));
    if about["kind"] == "story" {
        return (said("story"), None);
    }
    let quote = about["quote"].as_str().filter(|_| about["kind"] == "message").map(one_line).filter(|q| !q.is_empty());
    match quote {
        Some(quote) => (said(if comment { "commented" } else { "replied" }), Some(cut(&quote, IN_QUOTE))),
        None => (if comment { said("commented") } else { None }, None),
    }
}

async fn our_account(reader: &Ctx, db: &Db, place: &Place, message: &Row) -> Result<Option<String>, Error> {
    if let Some(mailbox) = text(message, "mailbox_id") {
        let CallResult::Ok { data, .. } = reader.tools().call("mailboxes.list", json!({})).await? else { return Ok(None) };
        let open: Vec<&Value> = data["mailboxes"].as_array().into_iter().flatten().filter(|m| m["disconnectedAt"].is_null()).collect();
        return Ok(open.iter().find(|m| open.len() > 1 && m["id"] == mailbox.as_str()).and_then(|m| m["address"].as_str()).map(str::to_owned));
    }
    let Some(id) = text(message, "channel_account_id") else { return Ok(None) };
    let found = rows_of(
        db,
        "SELECT b.id, b.name, b.address FROM channel_accounts a JOIN channel_accounts b ON b.sub_account_id = a.sub_account_id AND b.account_id = a.account_id AND b.channel = a.channel AND b.deleted_at IS NULL AND b.status <> 'disconnected'
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id.as_str())],
    )
    .await?;
    let account = found.iter().find(|a| found.len() > 1 && id_of(a) == id);
    Ok(account.and_then(|a| match (text(a, "address").filter(|t| !t.is_empty()), text(a, "name").filter(|t| !t.is_empty())) {
        (Some(address), _) if address.starts_with('@') && s(message, "channel") != "facebook" => Some(address),
        (Some(address), Some(name)) if name != address && !address.starts_with('@') => Some(format!("{name}, {}", madops_base::shared::phone::display_phones(&address))),
        (address, name) => name.or(address),
    }))
}

struct Reading<'a> {
    ctx: &'a Ctx,
    platform: &'a Platform,
    db: &'a Db,
    place: &'a Place,
    reader: MailReader,
    sight: RecordVisibility,
    hides: bool,
    knows: bool,
    phones: Vec<String>,
}

struct Who {
    name: String,
    handle: Option<String>,
    picture: Option<String>,
}

#[derive(Default)]
struct Content {
    blocks: Vec<EmailBlock>,
    lead: String,
    sent: String,
}

impl Content {
    fn told(&self) -> &str {
        if self.lead.is_empty() { &self.sent } else { &self.lead }
    }
}

impl<'a> Reading<'a> {
    async fn of(ctx: &'a Ctx, platform: &'a Platform, db: &'a Db, place: &'a Place, input: &Value) -> Result<Reading<'a>, Error> {
        let sight = contact_sight(ctx, place).await?;
        let hides = hides_any(&hidden_addresses(&sight.hidden_fields));
        Ok(Self { ctx, platform, db, place, reader: MailReader::of(input, ctx.now()), hides, knows: reads_contacts(ctx, place).await?, sight, phones: Vec::new() })
    }

    fn seen(&self, text: &str) -> String {
        let safe = hide_secrets(text);
        if self.hides { unseen_addresses_of(&safe, &self.phones) } else { safe }
    }

    fn own(&self, key: &str) -> String {
        words(&self.reader.language, &format!("server.message.{key}"), &[])
    }

    fn notice(&self, key: &str, values: &[(&str, &str)]) -> String {
        self.reader.notice(key, values)
    }

    fn hidden(&self, field: &str) -> bool {
        !self.knows || with_other_forms(&self.sight.hidden_fields).iter().any(|f| f == field)
    }

    async fn who(&mut self, contact_id: &str, newest: Option<(&Row, &Value)>) -> Result<Who, Error> {
        let contact = one_of(self.db, "SELECT handles, photo_file_id, email, phone, phones FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[p(self.place.sub_account_id.as_str()), p(self.place.account_id.as_str()), p(contact_id)]).await?.unwrap_or_default();
        self.phones = get(&contact, "phones").as_array().into_iter().flatten().filter_map(|held| held["value"].as_str()).map(str::to_owned).chain(text(&contact, "phone")).collect();
        let channel = newest.map_or_else(String::new, |(row, _)| s(row, "channel"));
        let from = newest.and_then(|(_, out)| out["from"].as_str()).filter(|from| *from != HIDDEN_ADDRESS && !from.is_empty()).map(str::to_owned);
        let handle = match channel.as_str() {
            "email" => from.clone(),
            "sms" | "mms" | "whatsapp" | "call" => from.as_deref().filter(|f| f.starts_with('+')).map(|f| display_phone(f, None)),
            "" | FEEDBACK => text(&contact, "phone").filter(|_| !self.hidden("phone")).map(|f| display_phone(&f, None)).or_else(|| text(&contact, "email").filter(|_| !self.hidden("email"))),
            _ if self.hidden("handles") => None,
            _ => get(&contact, "handles").as_array().into_iter().flatten().find(|h| h["channel"] == channel.as_str() && h["value"].as_str() == newest.and_then(|(row, _)| text(row, "from_address")).as_deref()).and_then(|h| h["username"].as_str()).map(|u| format!("@{}", u.trim_start_matches('@'))),
        };
        let ids = [contact_id.to_owned()];
        let named = record_names(self.db, &self.place.sub_account_id, &ids, Some(&self.sight)).await?.get(contact_id).cloned();
        let named = named.filter(|n| !n.is_empty() && *n != format!("this {}", kind_spec("contact").word)).map(|n| madops_base::shared::phone::display_phones(&self.seen(&n)));
        let name = named.or_else(|| handle.clone()).unwrap_or_else(|| self.own("someone"));
        let picture = match (text(&contact, "photo_file_id").filter(|_| !self.hidden("photoFileId")), newest) {
            (Some(file), Some((row, _))) if hidden_files(self.ctx, self.place, std::slice::from_ref(&file)).await?.is_empty() => picture_link(self.platform, self.db, self.place, &id_of(row), &file, Shape::Face).await?.map(|(url, _, _)| url),
            _ => None,
        };
        Ok(Who { name, handle, picture })
    }

    fn head(&self, who: &Who, place: &str, channel: &str, at: i64) -> EmailBlock {
        let source = [Some(place.to_owned()), who.handle.clone().filter(|h| *h != who.name)].into_iter().flatten().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        EmailBlock::Sender { name: who.name.clone(), at: self.reader.at(at), source, picture: who.picture.clone(), mark: mark_link(self.platform, channel) }
    }

    async fn content(&self, rows: &[Row], shown: &[Value]) -> Result<Content, Error> {
        let mut blocks: Vec<EmailBlock> = Vec::new();
        let mut lead = String::new();
        let mut sent = String::new();
        let mut files: HashMap<String, Row> = HashMap::new();
        let ids: Vec<String> = rows.iter().flat_map(|m| strings(get(m, "attachment_ids"))).collect();
        if !ids.is_empty() {
            let mut params = place_params(self.place);
            params.push(arr(&ids));
            for file in rows_of(self.db, "SELECT id, file_id, file_name, content_type, size_bytes, blocked FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL", &params).await? {
                files.insert(id_of(&file), file);
            }
        }
        let is_photo = |f: &Row| s(f, "content_type").starts_with("image/") && text(f, "file_id").is_some() && !truthy(get(f, "blocked"));
        let several = files.values().filter(|f| is_photo(f)).count() > 1;
        let (mut photos_left, mut rows_left) = (PHOTOS, FILE_ROWS);
        for (row, out) in rows.iter().zip(shown) {
            let (channel, comment) = (s(row, "channel"), is_comment(row));
            let body = out["body"].as_str().unwrap_or_default();
            let said = if channel == "email" { Some(own_words(body)).filter(|own| !own.is_empty() || !strings(get(row, "attachment_ids")).is_empty()).unwrap_or_else(|| body.to_owned()) } else { body.to_owned() };
            let shared = &out["shared"];
            let said = if trim(&said).is_empty() { ["title", "url"].iter().filter_map(|key| shared[key].as_str()).collect::<Vec<_>>().join("\n") } else { said };
            let said = cut(&self.seen(&said), IN_MESSAGE);
            let title = out["subject"].as_str().map(|t| cut(&self.seen(&one_line(t)), IN_QUOTE)).filter(|t| channel == "email" && !t.is_empty());
            let (label, quote) = answered(&self.reader.language, &out["inReplyTo"], comment);
            if !said.is_empty() {
                lead = one_line(&said);
            } else if let Some(title) = &title {
                lead = title.clone();
            }
            if !said.is_empty() || label.is_some() || title.is_some() {
                blocks.push(EmailBlock::Message { text: said, label, quote: quote.map(|q| self.seen(&q)), title });
            }
            let (mut photos, mut others, mut images, mut more) = (Vec::new(), Vec::new(), 0, 0);
            for file in strings(get(row, "attachment_ids")).iter().filter_map(|id| files.get(id)) {
                let kind = s(file, "content_type");
                if truthy(get(file, "blocked")) {
                    let told = words(&self.reader.language, "server.message.blocked", &[("name", &self.seen(&s(file, "file_name")))]);
                    if lead.is_empty() {
                        sent = told.clone();
                    }
                    others.push(EmailBlock::Note { text: told });
                    continue;
                }
                if is_photo(file) && photos_left > 0 {
                    let shape = if several { Shape::Tile } else { Shape::Whole };
                    if let Some((url, width, height)) = picture_link(self.platform, self.db, self.place, &id_of(row), &s(file, "file_id"), shape).await? {
                        if channel == "email" && width.min(height) < SMALLEST_IN_EMAIL {
                            continue;
                        }
                        images += 1;
                        photos_left -= 1;
                        photos.push(EmailPhoto { url, width, height });
                        continue;
                    }
                }
                images += u64::from(is_photo(file));
                if is_photo(file) && photos_left == 0 {
                    more += 1;
                    continue;
                }
                if rows_left == 0 {
                    continue;
                }
                rows_left -= 1;
                let row = self.reader.file(&kind, &self.seen(&s(file, "file_name")), crate::util::num(file, "size_bytes"));
                if let (true, EmailBlock::File { label, .. }) = (lead.is_empty(), &row) {
                    sent = label.clone();
                }
                others.push(row);
            }
            if !photos.is_empty() {
                if lead.is_empty() {
                    sent = if images > 1 { counted(&self.reader.language, "server.message.photos", images, &[]) } else { self.own("photo") };
                }
                blocks.push(EmailBlock::Photos { photos, alt: self.own("photo") });
            }
            if more > 0 {
                blocks.push(EmailBlock::Note { text: counted(&self.reader.language, "server.message.morePhotos", more, &[]) });
            }
            blocks.append(&mut others);
        }
        if blocks.is_empty() {
            sent = self.own("nothing");
            blocks.push(EmailBlock::Note { text: sent.clone() });
        }
        Ok(Content { blocks, lead, sent })
    }
}

async fn reader_of(ctx: &Ctx, input: &Value) -> Result<Option<Ctx>, Error> {
    let principal = Principal { kind: PrincipalKind::User, id: input["userId"].as_str().unwrap_or_default().to_owned(), on_behalf_of: None };
    reader_as(ctx, principal, "conversations.messages.list").await
}

async fn seen_conversation(reader: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Option<Row>, Error> {
    match visible_conversation(reader, db, place, id, false, false).await {
        Ok(row) => Ok(Some(row)),
        Err(Error::Tool(error)) if error.code == madops_base::error::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let unseen = json!({ "seen": false, "title": input["title"], "lead": "", "blocks": [], "page": null, "action": null });
    let Some(reader) = reader_of(&ctx, &input).await? else { return Ok(unseen) };
    let mut r = Reading::of(&reader, &deps.platform, db, &place, &input).await?;
    if let Some(what) = input["what"].as_str() {
        if let "team-chat" | "chat-added" = what {
            return team_chat(&r, what, &input).await;
        }
        if what == "mention" {
            return mention(&mut r, &input).await;
        }
        return Ok(describe_event(&mut r, what, &input).await?.unwrap_or(unseen));
    }
    let conversation_id = input["id"].as_str().unwrap_or_default();
    let Some(conversation) = seen_conversation(&reader, db, &place, conversation_id).await? else { return Ok(unseen) };
    let mut rows = waiting_messages(&reader, db, &place, &conversation, &strings(&input["messageIds"])).await?;
    let Some(newest) = rows.last().cloned() else { return Ok(unseen) };
    let all = rows.len();
    let rows = rows.split_off(all.saturating_sub(SHOWN));
    let of = |m: &Row| (s(m, "channel"), text(m, "channel_account_id"), text(m, "from_address"), is_comment(m));
    let (channel, comment) = (s(&newest, "channel"), is_comment(&newest));
    let said_channel = channel_said(&r.reader.language, &channel, comment);
    let mut blocks = Vec::new();
    let (mut name, mut last) = (String::new(), Content::default());
    for run in rows.chunk_by(|a, b| of(a) == of(b)) {
        let Some(newest) = run.last() else { continue };
        let shown = messages_out(db, &place, run, &r.sight).await?;
        let channel = s(newest, "channel");
        let who = r.who(&s(newest, "contact_id"), shown.last().map(|out| (newest, out))).await?;
        last = r.content(run, &shown).await?;
        blocks.push(r.head(&who, &channel_said(&r.reader.language, &channel, is_comment(newest)), &channel, ms(newest, "at").unwrap_or_else(|| ctx.now())));
        blocks.append(&mut last.blocks);
        if let Some(account) = our_account(&reader, db, &place, newest).await? {
            blocks.push(EmailBlock::Note { text: words(&r.reader.language, "server.message.sentTo", &[("account", &account)]) });
        }
        name = who.name;
    }
    if all > rows.len() {
        blocks.push(EmailBlock::Note { text: counted(&r.reader.language, "server.message.earlier", (all - rows.len()) as u64, &[]) });
    }

    let told = if all > 1 { counted(&r.reader.language, "server.message.several", all as u64, &[]) } else { cut(last.told(), IN_SUBJECT) };
    let key = match channel.as_str() {
        "email" => "emailSubject",
        "sms" | "mms" => "textSubject",
        _ if comment && all == 1 => "comment",
        _ => "subject",
    };
    let subject = if said_channel.is_empty() { format!("{name}: {told}") } else { words(&r.reader.language, &format!("server.message.{key}"), &[("name", &name), ("channel", &said_channel), ("text", &told)]) };
    Ok(json!({
        "seen": true,
        "title": subject,
        "lead": cut(last.told(), IN_QUOTE),
        "blocks": serde_json::to_value(&blocks)?,
        "page": fix_page(Some(place.sub_account_id.as_str()), &format!("conversations/{conversation_id}")),
        "action": r.own("open"),
    }))
}

async fn customers_message(r: &Reading<'_>, conversation_id: &str, id: Option<&str>, until: Option<i64>) -> Result<Option<Row>, Error> {
    let mut params = place_params(r.place);
    params.extend([p(conversation_id), p(id), p(until.map(iso_ms))]);
    let sight = message_sight_sql(r.ctx, r.place, &mut params).await?;
    one_of(
        r.db,
        &format!(
            "SELECT m.* FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.direction = 'inbound' AND m.deleted_at IS NULL AND m.unsent_at IS NULL
                AND ($4::uuid IS NULL OR m.id = $4) AND ($5::timestamptz IS NULL OR m.at <= $5) AND {sight}
              ORDER BY m.at DESC, m.id DESC LIMIT 1"
        ),
        &params,
    )
    .await
}

async fn describe_event(r: &mut Reading<'_>, what: &str, input: &Value) -> Result<Option<Value>, Error> {
    let (db, place) = (r.db, r.place);
    let ticket = match input["ticketId"].as_str() {
        Some(id) => ticket_row(db, place, id, false).await?.filter(|t| get(t, "deleted_at").is_null()),
        None => None,
    };
    let is_ticket = matches!(what, "ticket" | "ticket-assigned");
    let conversation_id = match &ticket {
        Some(ticket) if sees_contact(r.ctx, db, place, &s(ticket, "contact_id")).await? => s(ticket, "conversation_id"),
        _ if is_ticket => return Ok(None),
        _ => input["id"].as_str().unwrap_or_default().to_owned(),
    };
    let conversation = seen_conversation(r.ctx, db, place, &conversation_id).await?;
    let Some(contact_id) = conversation.as_ref().map(|c| s(c, "contact_id")).or_else(|| ticket.as_ref().filter(|_| what == "ticket-assigned").map(|t| s(t, "contact_id"))) else { return Ok(None) };
    let row = match (&conversation, what) {
        (None, _) => None,
        (_, "feedback") => match strings(&input["messageIds"]).first() {
            Some(id) => customers_message(r, &conversation_id, Some(id), None).await?,
            None => None,
        },
        (_, _) => customers_message(r, &conversation_id, None, ticket.as_ref().and_then(|t| ms(t, "created_at"))).await?,
    };
    let rows: Vec<Row> = row.into_iter().collect();
    let shown = messages_out(db, place, &rows, &r.sight).await?;
    let newest = rows.first().zip(shown.first());
    let kind = rows.first().map_or_else(String::new, |m| s(m, "kind"));
    let channel = rows.first().map_or_else(String::new, |m| s(m, "channel"));
    let who = r.who(&contact_id, newest).await?;
    let mut content = if rows.is_empty() || kind == "call" { Content::default() } else { r.content(&rows, &shown).await? };
    let subject = ticket.as_ref().map(|t| cut(&r.seen(&one_line(&s(t, "subject"))), IN_QUOTE)).filter(|t| !t.is_empty() && t != NO_SUBJECT);
    let stars = rows.first().and_then(|m| get(m, "rating").as_u64()).filter(|_| what == "feedback").map(|n| n.min(5) as usize);
    let headline = if is_ticket { subject.clone() } else { stars.map(|n| format!("{}{}  {}", "★".repeat(n), "☆".repeat(5 - n), r.notice("rated", &[("rating", &n.to_string())]))) };
    if let Some(headline) = headline {
        match content.blocks.iter_mut().find_map(|b| if let EmailBlock::Message { title, text, .. } = b { Some((title, text)) } else { None }) {
            Some((title, text)) => {
                if one_line(text) == headline {
                    text.clear();
                }
                *title = Some(headline);
            }
            None => {
                let nothing = r.own("nothing");
                content.blocks.retain(|b| !matches!(b, EmailBlock::Note { text } if *text == nothing));
                content.blocks.insert(0, EmailBlock::Message { text: String::new(), label: None, quote: None, title: Some(headline) });
            }
        }
    }
    let reason = input["reason"].as_str().map(|t| cut(&r.seen(t), REASON)).filter(|t| !t.is_empty());
    if let Some(reason) = &reason {
        content.blocks.insert(0, match input["saidBy"].as_str() {
            Some(agent) => EmailBlock::Note { text: r.notice("with", &[("about", agent), ("text", reason)]) },
            None => EmailBlock::Text { text: reason.clone() },
        });
    }
    if let (Some(message), false) = (rows.first(), matches!(what, "feedback" | "ticket"))
        && let Some(account) = our_account(r.ctx, db, place, message).await?
    {
        content.blocks.push(EmailBlock::Note { text: words(&r.reader.language, "server.message.sentTo", &[("account", &account)]) });
    }
    if let Some(by) = input["by"].as_str() {
        let named = rows_of(db, "SELECT name FROM users WHERE account_id = $1 AND id = $2", &[p(place.account_id.as_str()), p(by)]).await?;
        if let Some(name) = named.first().and_then(|u| text(u, "name")) {
            content.blocks.push(EmailBlock::Note { text: r.notice("assignedBy", &[("user", &name)]) });
        }
    }
    let on = match kind.as_str() {
        "call" | "voicemail" | FEEDBACK => r.notice(&kind, &[]),
        _ => channel_said(&r.reader.language, &channel, rows.first().is_some_and(is_comment)),
    };
    let said = match what {
        "feedback" => r.notice("feedback", &[]),
        "ticket" | "ticket-assigned" => r.notice("ticket", &[]),
        _ => on.clone(),
    };
    content.blocks.insert(0, r.head(&who, &said, if is_ticket { "" } else { &channel }, rows.first().and_then(|m| ms(m, "at")).unwrap_or_else(|| r.ctx.now())));

    let name = who.name.as_str();
    let about = match what {
        "feedback" => r.notice("feedbackFrom", &[("name", name)]),
        "ticket" => r.notice("ticketFrom", &[("name", name)]),
        "ticket-assigned" => r.notice("ticketAssigned", &[("name", name)]),
        "assigned" => r.notice("assigned", &[("name", name)]),
        "unanswered" if on.is_empty() => r.notice("unanswered", &[("name", name)]),
        "unanswered" => r.notice("unansweredOn", &[("name", name), ("channel", &on)]),
        _ if on.is_empty() => r.notice("needs", &[("name", name)]),
        _ => r.notice("needsOn", &[("name", name), ("channel", &on)]),
    };
    let told = subject.filter(|_| is_ticket).unwrap_or_else(|| content.told().to_owned());
    let title = if told.is_empty() { about } else { r.notice("with", &[("about", &about), ("text", &cut(&told, IN_SUBJECT))]) };
    let to_ticket = ticket.as_ref().filter(|_| what == "ticket-assigned");
    let page = to_ticket.map_or_else(|| format!("conversations/{conversation_id}"), |t| format!("conversations/tickets/{}", id_of(t)));
    Ok(Some(json!({
        "seen": true,
        "title": title,
        "lead": cut(if content.told().is_empty() { reason.as_deref().unwrap_or(&told) } else { content.told() }, IN_QUOTE),
        "blocks": serde_json::to_value(&content.blocks)?,
        "page": fix_page(Some(place.sub_account_id.as_str()), &page),
        "action": if to_ticket.is_some() { r.notice("openTicket", &[]) } else { r.own("open") },
    })))
}

async fn team_chat(r: &Reading<'_>, what: &str, input: &Value) -> Result<Value, Error> {
    let (db, place) = (r.db, r.place);
    let (sub, account) = (place.sub_account_id.as_str(), place.account_id.as_str());
    let (id, me) = (input["id"].as_str().unwrap_or_default(), input["userId"].as_str().unwrap_or_default());
    let chat = one_of(db, "SELECT * FROM team_chats WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL AND $4 = ANY (member_ids)", &[p(sub), p(account), p(id), p(me)]).await?;
    let Some(chat) = chat else { return Ok(staff_mail::unseen(input)) };
    let members = rows_of(db, "SELECT name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[]) AND id <> $3 ORDER BY name, id", &[p(account), arr(&strings(get(&chat, "member_ids"))), p(me)]).await?;
    let names = members.iter().map(|u| s(u, "name")).collect::<Vec<_>>().join(", ");
    let name = text(&chat, "name");
    let here = r.notice("chat", &[]);
    let page = Some(fix_page(Some(sub), &format!("conversations/internal-chat?chat={id}")));
    let open = r.notice("openChat", &[]);
    if what == "chat-added" {
        let by = match input["by"].as_str() {
            Some(by) => user_name(db, account, by).await?,
            None => None,
        }
        .unwrap_or_else(|| r.own("someone"));
        let title = match &name {
            Some(chat) => r.notice("chatAdded", &[("name", &by), ("chat", chat)]),
            None => r.notice("chatAddedPlain", &[("name", &by)]),
        };
        let blocks = [r.reader.teammate(&by, here, r.ctx.now()), EmailBlock::Text { text: title.clone() }];
        return staff_mail::told(&title, "", &blocks, page, &open);
    }
    let message = one_of(
        db,
        "SELECT * FROM team_chat_messages WHERE sub_account_id = $1 AND account_id = $2 AND chat_id = $3 AND id = $4 AND deleted_at IS NULL",
        &[p(sub), p(account), p(id), p(strings(&input["messageIds"]).first().cloned())],
    )
    .await?;
    let Some(message) = message else { return Ok(staff_mail::unseen(input)) };
    let by = user_name(db, account, &s(&message, "author_id")).await?.unwrap_or_else(|| r.own("someone"));
    let named = name.as_deref().or(Some(names.as_str()).filter(|_| members.len() > 1));
    let source = named.map_or_else(|| here.clone(), |chat| format!("{here} · {chat}"));
    let body = written(&s(&message, "body"));
    let mut blocks = vec![r.reader.teammate(&by, source, ms(&message, "at").unwrap_or_else(|| r.ctx.now()))];
    if !body.is_empty() {
        blocks.push(EmailBlock::Message { text: body.clone(), label: None, quote: None, title: None });
    }
    let files = rows_of(
        db,
        "SELECT name, content_type, size FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY created_at, id",
        &[p(sub), p(account), arr(&strings(get(&message, "file_ids")))],
    )
    .await?;
    blocks.extend(files.iter().map(|f| r.reader.file(&s(f, "content_type"), &hide_secrets(&s(f, "name")), crate::util::num(f, "size"))));
    let told = match blocks.get(1) {
        Some(EmailBlock::File { label, .. }) => label.clone(),
        _ => body,
    };
    let about = name.as_deref().map_or_else(|| by.clone(), |chat| r.notice("chatIn", &[("name", &by), ("chat", chat)]));
    staff_mail::told(&r.reader.subject(&about, &told), &told, &blocks, page, &open)
}

async fn mention(r: &mut Reading<'_>, input: &Value) -> Result<Value, Error> {
    let (db, place) = (r.db, r.place);
    let id = input["id"].as_str().unwrap_or_default();
    let Some(conversation) = seen_conversation(r.ctx, db, place, id).await? else { return Ok(staff_mail::unseen(input)) };
    let mut params = place_params(place);
    params.extend([p(id), p(strings(&input["messageIds"]).first().cloned())]);
    let sight = message_sight_sql(r.ctx, place, &mut params).await?;
    let sql = format!("SELECT m.* FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.id = $4 AND m.kind = 'comment' AND m.deleted_at IS NULL AND {sight}");
    let Some(comment) = one_of(db, &sql, &params).await? else { return Ok(staff_mail::unseen(input)) };
    let by = match s(&comment, "author_kind").as_str() {
        "user" => user_name(db, &place.account_id, &s(&comment, "author_id")).await?.unwrap_or_else(|| r.own("someone")),
        "workflow" => r.notice("workflow", &[]),
        _ => r.notice("agent", &[]),
    };
    let last = customers_message(r, id, None, ms(&comment, "created_at")).await?.filter(|m| !matches!(s(m, "kind").as_str(), "call" | "voicemail"));
    let rows: Vec<Row> = last.into_iter().collect();
    let mut shown = messages_out(db, place, &rows, &r.sight).await?;
    name_others(db, place, &s(&conversation, "contact_id"), &rows, &mut shown).await?;
    let customer = r.who(&s(&conversation, "contact_id"), rows.first().zip(shown.first())).await?.name;
    let said_by = shown.first().and_then(|m| m["otherAddress"].as_str()).map_or_else(|| customer.clone(), str::to_owned);
    let theirs = if rows.is_empty() { String::new() } else { r.content(&rows, &shown).await?.told().to_owned() };
    let body = cut(&r.seen(&s(&comment, "body")), IN_MESSAGE);
    let quote = Some(cut(&theirs, IN_QUOTE)).filter(|q| !q.is_empty());
    let blocks = [
        r.reader.teammate(&by, r.notice("commentOn", &[("name", &customer)]), ms(&comment, "created_at").unwrap_or_else(|| r.ctx.now())),
        EmailBlock::Message { text: body.clone(), label: quote.is_some().then_some(said_by), quote, title: None },
    ];
    let page = fix_page(Some(place.sub_account_id.as_str()), &format!("conversations/{id}"));
    staff_mail::told(&r.reader.subject(&r.notice("mentioned", &[("name", &by)]), &body), &body, &blocks, Some(page), &r.own("open"))
}

async fn call_picture(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = json!({ "picture": null });
    let Some(reader) = reader_of(&ctx, &input).await? else { return Ok(none) };
    let mut r = Reading::of(&reader, &deps.platform, db, &place, &input).await?;
    let entry = one_of(
        db,
        "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND kind IN ('call', 'voicemail') AND call ->> 'callId' = $3 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(input["callId"].as_str())],
    )
    .await?;
    let Some(entry) = entry else { return Ok(none) };
    if !sees_contact(&reader, db, &place, &s(&entry, "contact_id")).await? {
        return Ok(none);
    }
    Ok(json!({ "picture": r.who(&s(&entry, "contact_id"), Some((&entry, &Value::Null))).await?.picture }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "conversations.notification.describe",
        title: "Describe a customer's messages for a Notification's email",
        description: "For the Notifications mailer only: the messages a Notification is about, as the User it goes to may see them now: who wrote, from which handle, email or number (which a Role that hides them never shows), on which Channel and to which of its accounts, when, what they wrote and answered, and the pictures and files they sent. Messages that were read, answered, unsent or deleted meanwhile are left out; with none left, or none this User sees, it answers not seen. With what, the mail is about something that happened to the conversation instead (a Ticket, private feedback, a new assignee, a wait for a person), and shows the customer's own message it speaks of; or it is a teammate's message in an internal chat, a chat the User was added to, or an internal comment that mentions them.",
        input: z::object([
            ("userId", id()),
            ("id", id()),
            ("messageIds", z::array(id()).max(200)),
            ("what", z::enumeration(&["assigned", "waiting", "unanswered", "ticket", "ticket-assigned", "feedback", "team-chat", "chat-added", "mention"]).optional()),
            ("ticketId", id().optional()),
            ("by", id().optional()),
            ("reason", z::string().max(20_000).optional()),
            ("saidBy", z::string().max(500).optional()),
            ("title", z::string().max(500)),
            ("timeZone", z::string().min(1).max(100)),
            ("clock", z::enumeration(&["12h", "24h"])),
            ("language", z::string().max(20)),
        ]),
        output: z::object([
            ("seen", z::boolean()),
            ("title", z::string()),
            ("lead", z::string()),
            ("blocks", z::array(z::unknown())),
            ("page", z::string().nullable()),
            ("action", z::string().nullable()),
        ]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "messageIds": [EXAMPLE_ID], "title": "New message", "timeZone": "America/New_York", "clock": "12h", "language": "en" })],
        handler: handler(describe),
        ..Tool::default()
    }), record_tool(Tool {
        name: "conversations.notification.picture",
        title: "Find a caller's picture for a Notification's email",
        description: "For the phone's Notification emails only: a link to the picture of the Contact a call is filed with, when the User the email goes to may see that Contact and its photo; null otherwise.",
        input: z::object([("userId", id()), ("callId", id())]),
        output: z::object([("picture", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "userId": EXAMPLE_ID, "callId": EXAMPLE_ID })],
        handler: handler(call_picture),
        ..Tool::default()
    })]
}
