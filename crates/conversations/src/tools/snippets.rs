// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};

use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::references::{INSERTS, inserts_pattern};
use madops_base::record::util::{EXAMPLE_ID, acting_user, iso_of};
use madops_base::record::{Place, configuration, contact_sight, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::declared::conversations::{ChannelPost, ChannelProvider, HideComment, PostAsk, channel_provider_for};
use madops_base::shared::templates::{TemplateCard, card_matches, template_card, template_list_input_with, text_preview};
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use crate::calls::{EMAIL_TEST, USER_GET, own_address, send_test_email};
use crate::catalogue::post_address;
use crate::deps::{Deps, deps_of};
use crate::merge::{merge_fields_of, render_sample};
use crate::objects::{MESSAGE, SNIPPET, change_object, load_object, log_object};
use crate::schemas::{comment_post, id, message, snippet};
use crate::store::{MODULE, message_out, visible_message};
use crate::tools::channels::{account_key, json_map};
use crate::util::{Row, get, id_of, one_of, p, rows_of, s, str_of, text};
use madops_base::json::string_of as given;

fn snippet_out(row: &Row) -> Result<Value, Error> {
    let body = s(row, "body");
    let subject = text(row, "subject");
    let merge = match &subject {
        None => merge_fields_of(&body),
        Some(subject) => merge_fields_of(&format!("{subject}\n{body}")),
    };
    Ok(json!({
        "id": id_of(row),
        "name": s(row, "name"),
        "body": body,
        "subject": subject,
        "folder": text(row, "folder"),
        "mergeFields": merge,
        "createdAt": iso_of(get(row, "created_at"), "created_at")?,
    }))
}

fn snippet_card(row: &Row) -> Result<TemplateCard, Error> {
    Ok(TemplateCard {
        id: id_of(row),
        kind: "snippet".to_owned(),
        name: s(row, "name"),
        description: text(row, "subject"),
        category: text(row, "folder"),
        tags: Vec::new(),
        source: "saved".to_owned(),
        updated_at: Some(iso_of(get(row, "created_at"), "created_at")?),
        preview: text_preview(Some(&s(row, "body"))),
        saved: None,
    })
}

async fn name_free(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<(), Error> {
    let clash = one_of(
        db,
        "SELECT 1 FROM conversation_snippets WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3) AND deleted_at IS NULL AND ($4::uuid IS NULL OR id <> $4)",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(name), p(except.map(str::to_owned))],
    )
    .await?;
    if clash.is_some() {
        return Err(invalid("name", format!("The name \"{name}\" is taken by another snippet.")).into());
    }
    Ok(())
}

async fn live(db: &Db, place: &Place, id: &str) -> Result<Row, Error> {
    match load_object(db, place, &SNIPPET, id, true).await? {
        Some(row) if get(&row, "deleted_at").is_null() => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = given(&input, "name").unwrap_or_default();
    name_free(db, &place, &name, None).await?;
    let row = one_of(
        db,
        "INSERT INTO conversation_snippets (sub_account_id, account_id, id, name, body, folder, subject) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING *",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(new_id()),
            p(name.as_str()),
            p(given(&input, "body").unwrap_or_default()),
            p(given(&input, "folder")),
            p(given(&input, "subject")),
        ],
    )
    .await?
    .ok_or_else(|| Error::other("a new snippet came back empty"))?;
    log_object(&ctx, &SNIPPET, None, &row);
    snippet_out(&row)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live(db, &place, &given(&input, "id").unwrap_or_default()).await?;
    let mut set = Map::new();
    if let Some(name) = input.get("name") {
        if name != get(&row, "name") {
            name_free(db, &place, &str_of(name), Some(&id_of(&row))).await?;
            set.insert("name".into(), name.clone());
        }
    }
    if let Some(body) = input.get("body") {
        if body != get(&row, "body") {
            set.insert("body".into(), body.clone());
        }
    }
    for key in ["folder", "subject"] {
        if let Some(value) = input.get(key) {
            if value != get(&row, key) {
                set.insert(key.into(), value.clone());
            }
        }
    }
    if set.is_empty() {
        return Ok(kept(&ctx, snippet_out(&row)?));
    }
    snippet_out(&change_object(&ctx, db, &place, &SNIPPET, &row, &set).await?)
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live(db, &place, &given(&input, "id").unwrap_or_default()).await?;
    let mut set = Map::new();
    set.insert("deleted_at".into(), json!(iso_ms(database_now(db).await?)));
    snippet_out(&change_object(&ctx, db, &place, &SNIPPET, &row, &set).await?)
}

async fn test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live(db, &place, &given(&input, "id").unwrap_or_default()).await?;
    let to = match acting_user(&ctx.tenant) {
        None => None,
        Some(me) => own_address(&ctx, &me).await?,
    };
    let Some(to) = to else {
        return Err(invalid("id", "A test goes to your own email address, and this caller has none: send it as a User.").into());
    };
    let subject = text(&row, "subject").unwrap_or_else(|| s(&row, "name"));
    send_test_email(&ctx, &to, &render_sample(&subject), &render_sample(&s(&row, "body"))).await?;
    Ok(json!({ "to": to }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(
        db,
        "SELECT * FROM conversation_snippets WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR folder = $3)
           AND ($4::text IS NULL OR concat(subject, ' ', body) ~* $4)
         ORDER BY folder NULLS FIRST, lower(name), id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(given(&input, "folder")), p(given(&input, "inserts").map(|field| inserts_pattern(&field)))],
    )
    .await?;
    let query = given(&input, "query");
    let category = given(&input, "category");
    let source = given(&input, "source");
    let mut snippets = Vec::new();
    let mut cards = Vec::new();
    for row in &found {
        let card = snippet_card(row)?;
        if card_matches(&card, query.as_deref(), category.as_deref(), source.as_deref()) {
            snippets.push(snippet_out(row)?);
            cards.push(serde_json::to_value(&card).map_err(|e| Error::other(e.to_string()))?);
        }
    }
    Ok(json!({ "snippets": snippets, "cards": cards, "nextCursor": null }))
}

fn settings() -> Permission {
    Permission { module: MODULE, action: RoleAction::ManageSettings }
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "conversations.snippets.create",
            title: "Add a snippet",
            description: "Saves a reply to insert later, in a folder, with merge fields such as {{contact.first_name}} and a fallback after a bar: {{contact.first_name|there}}. With a subject it is an email snippet, whose subject an email takes.",
            input: z::object([
                ("name", z::string().trim().min(1.0).max(200.0)),
                ("body", z::string().min(1.0).max(10_000.0)),
                ("subject", z::string().trim().min(1.0).max(500.0).optional()),
                ("folder", z::string().trim().min(1.0).max(200.0).optional()),
            ]),
            output: snippet(),
            tables: vec!["conversation_snippets"],
            action_class: ActionClass::Reversible,
            permission: settings(),
            copy: configuration(),
            examples: vec![
                json!({ "name": "Hours", "body": "Hi {{contact.first_name|there}}, we open at 9am", "folder": "Opening" }),
                json!({ "name": "Welcome", "subject": "Welcome, {{contact.first_name|there}}", "body": "Thanks for choosing us." }),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.snippets.update",
            title: "Edit a snippet",
            description: "Changes a snippet's name, text, subject or folder; folder null takes it out of its folder, subject null makes it a text snippet.",
            input: z::object([
                ("id", id()),
                ("name", z::string().trim().min(1.0).max(200.0).optional()),
                ("body", z::string().min(1.0).max(10_000.0).optional()),
                ("subject", z::string().trim().min(1.0).max(500.0).nullable().optional()),
                ("folder", z::string().trim().min(1.0).max(200.0).nullable().optional()),
            ]),
            output: snippet(),
            tables: vec!["conversation_snippets"],
            action_class: ActionClass::Reversible,
            permission: settings(),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "body": "We open at 10am" })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.snippets.delete",
            title: "Delete a snippet",
            description: "Deletes a snippet. Undo brings it back in its folder.",
            input: z::object([("id", id())]),
            output: snippet(),
            tables: vec!["conversation_snippets"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: settings(),
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.snippets.list",
            title: "List snippets",
            description: "The Sub-account's snippets by folder and name, optionally of one folder, also as template cards (cards: category is the folder).",
            input: template_list_input_with([("folder", z::string().optional()), ("inserts", INSERTS.clone())]),
            output: z::object([("snippets", z::array(snippet())), ("cards", z::array(template_card())), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            copy: configuration(),
            examples: vec![json!({}), json!({ "folder": "Opening" })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "conversations.snippets.test",
            title: "Send yourself a snippet",
            description: "Emails a snippet to the caller's own address as a test, its merge fields shown as their fallbacks, under its subject (or its name). It goes from the caller's default sender and counts in no statistics.",
            input: z::object([("id", id())]),
            output: z::object([("to", z::string())]),
            tables: vec!["email_messages"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![USER_GET, EMAIL_TEST],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(test),
            ..Tool::default()
        }),
    ]
}

pub async fn hide_on_network(deps: &Deps, db: &Db, place: &Place, row: &Row, hidden: bool) -> Result<(), Error> {
    let account = one_of(
        db,
        "SELECT id, sub_account_id, external_id, name, key_secret_id FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(row, "channel_account_id"))],
    )
    .await?;
    let channel = s(row, "channel");
    let provider = match &account {
        Some(account) if deps.can(&channel, "hideComment").await? => channel_provider_for(&deps.providers().await?, &channel, &s(account, "sub_account_id")),
        _ => None,
    };
    let refused = || -> Error { invalid("messageId", format!("Comments on {channel} cannot be {} from here.", if hidden { "hidden" } else { "shown again" })).into() };
    let (Some(account), Some(provider)) = (account, provider) else { return Err(refused()) };
    let key = account_key(db, &account).await?;
    let request = HideComment {
        account: text(&account, "external_id").unwrap_or_else(|| s(&account, "name")),
        comment_id: text(row, "external_id").unwrap_or_default(),
        hidden,
        key,
    };
    match provider.hide_comment(&request).await {
        None => Err(refused()),
        Some(Ok(_)) => Ok(()),
        Some(Err(error)) => Err(error),
    }
}

const POST_KEPT_MS: i64 = 10 * 60_000;
const POST_RETRY_MS: i64 = 60_000;
const POSTS_KEPT: usize = 2_000;

#[derive(Clone)]
enum Asked {
    Post(ChannelPost),
    Nothing,
    Unasked,
}

struct KeptPost {
    until: Mutex<i64>,
    provider: Arc<dyn ChannelProvider>,
    ask: PostAsk,
    answer: OnceCell<Asked>,
}

static POSTS: LazyLock<Mutex<Vec<(String, Arc<KeptPost>)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn held_post(key: &str, now: i64) -> Option<Arc<KeptPost>> {
    let posts = POSTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    posts.iter().find(|(k, _)| k == key).map(|(_, e)| e.clone()).filter(|e| *e.until.lock().unwrap_or_else(std::sync::PoisonError::into_inner) > now)
}

fn keep_post(key: &str, now: i64, provider: Arc<dyn ChannelProvider>, ask: PostAsk) -> Arc<KeptPost> {
    let entry = Arc::new(KeptPost { until: Mutex::new(now + POST_KEPT_MS), provider, ask, answer: OnceCell::new() });
    let mut posts = POSTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    posts.retain(|(k, _)| k != key);
    posts.push((key.to_owned(), entry.clone()));
    let mut at = 0;
    while at < posts.len() {
        let until = *posts[at].1.until.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if posts.len() <= POSTS_KEPT && until > now {
            break;
        }
        if posts[at].0 == key {
            at += 1;
        } else {
            posts.remove(at);
        }
    }
    entry
}

struct About {
    post_id: Option<String>,
    comment_id: Option<String>,
    message_id: Option<String>,
}

async fn post_of(ctx: &Ctx, db: &Db, place: &Place, row: &Row) -> Result<Option<About>, Error> {
    let own = !get(row, "social_comment").is_null();
    let mut comment: Option<Row> = own.then(|| row.clone());
    let answered = get(row, "in_reply_to");
    let external = answered.get("externalId").and_then(Value::as_str).filter(|e| !e.is_empty());
    if comment.is_none() && answered.get("kind").and_then(Value::as_str) == Some("comment") && external.is_some() && !get(row, "channel_account_id").is_null() {
        let found = one_of(
            db,
            "SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND external_id = $4 AND social_comment IS NOT NULL AND deleted_at IS NULL
        ORDER BY at LIMIT 1",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(row, "channel_account_id")), p(external.unwrap_or_default())],
        )
        .await?;
        comment = match found {
            None => None,
            Some(found) => match visible_message(ctx, db, place, &id_of(&found), false).await {
                Ok(seen) => Some(seen),
                Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => None,
                Err(error) => return Err(error),
            },
        };
        if comment.is_none() {
            return Ok(Some(About { post_id: None, comment_id: None, message_id: None }));
        }
    }
    let Some(comment) = comment else { return Ok(None) };
    let post_id = get(&comment, "social_comment").get("postId").and_then(Value::as_str).map(str::to_owned);
    let comment_id = text(&comment, "external_id");
    let post_id = post_id.filter(|id| !id.is_empty() && Some(id) != comment_id.as_ref());
    Ok(Some(About { post_id, comment_id, message_id: Some(id_of(&comment)) }))
}

async fn hiding(input: Value, ctx: Ctx, hidden: bool) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_message(&ctx, db, &place, &given(&input, "messageId").unwrap_or_default(), true).await?;
    let social = get(&row, "social_comment").clone();
    let Value::Object(mut social) = social else {
        return Err(invalid("messageId", "This message is not a comment on a post.").into());
    };
    if social.get("hidden") == Some(&Value::Bool(hidden)) {
        return Ok(kept(&ctx, message_out(db, &place, &row, &contact_sight(&ctx, &place).await?).await?));
    }
    let post_id = social.get("postId").cloned().unwrap_or(Value::Null);
    social.insert("hidden".into(), json!(hidden));
    let mut set = Map::new();
    set.insert("social_comment".into(), Value::Object(social));
    let after = change_object(&ctx, db, &place, &MESSAGE, &row, &set).await?;
    ctx.activity.event(BusinessEventInput::new(
        if hidden { "social-comments.hidden" } else { "social-comments.unhidden" },
        json_map(json!({ "messageId": id_of(&row), "postId": post_id })),
    ));
    hide_on_network(&deps, db, &place, &row, hidden).await?;
    message_out(db, &place, &after, &contact_sight(&ctx, &place).await?).await
}

async fn hide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    hiding(input, ctx, true).await
}

async fn unhide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    hiding(input, ctx, false).await
}

async fn post(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_message(&ctx, db, &place, &given(&input, "messageId").unwrap_or_default(), false).await?;
    let Some(about) = post_of(&ctx, db, &place, &row).await? else {
        return Err(invalid("messageId", "This message is not a comment on a post, nor a reply to one.").into());
    };
    let channel = s(&row, "channel");
    let comment_id = if channel == "facebook" { about.comment_id.clone() } else { None };
    let url = about.post_id.as_deref().and_then(|id| post_address(&channel, id));
    let none = json!({ "found": false, "text": null, "imageUrl": null, "video": false, "url": url, "commentUrl": null, "commentMessageId": about.message_id });
    let Some(post_id) = about.post_id.clone() else { return Ok(none) };
    if get(&row, "channel_account_id").is_null() {
        return Ok(none);
    }
    let account = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(get(&row, "channel_account_id"))],
    )
    .await?;
    let Some(account) = account.filter(|a| get(a, "deleted_at").is_null() && s(a, "status") != "disconnected") else { return Ok(none) };
    let provider = channel_provider_for(&deps.providers().await?, &channel, &s(&account, "sub_account_id"));
    let Some(provider) = provider else { return Ok(none) };
    if !deps.can(&channel, "post").await? {
        return Ok(none);
    }
    let key = format!("{}\u{0}{}\u{0}{}\u{0}{post_id}\u{0}{}", place.account_id, place.sub_account_id, id_of(&account), comment_id.clone().unwrap_or_default());
    let entry = match held_post(&key, deps.now()) {
        Some(entry) => entry,
        None => {
            let token = account_key(db, &account).await?;
            let ask = PostAsk { account: text(&account, "external_id").unwrap_or_else(|| s(&account, "name")), post_id, key: token, comment_id };
            keep_post(&key, deps.now(), provider, ask)
        }
    };
    let asking = entry.clone();
    let clock = deps.clone();
    let got = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let asked = asking
                        .answer
                        .get_or_init(|| async {
                            match asking.provider.post(&asking.ask).await {
                                None | Some(Ok(None)) => Asked::Nothing,
                                Some(Ok(Some(post))) => Asked::Post(post),
                                Some(Err(_)) => {
                                    let mut until = asking.until.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    *until = (*until).min(clock.now() + POST_RETRY_MS);
                                    Asked::Unasked
                                }
                            }
                        })
                        .await;
                    Ok(match asked {
                        Asked::Post(post) => json!({ "post": post }),
                        Asked::Nothing | Asked::Unasked => json!({ "post": null }),
                    })
                })
            }),
            Some(OutsideOptions { limit_seconds: Some(15), again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    let Some(post) = got.get("post").filter(|p| !p.is_null()) else { return Ok(none) };
    let post: ChannelPost = serde_json::from_value(post.clone()).map_err(|e| Error::other(e.to_string()))?;
    Ok(json!({
        "found": true,
        "text": post.text,
        "imageUrl": post.image_url,
        "video": post.video,
        "url": post.url.or(url),
        "commentUrl": post.comment_url.flatten(),
        "commentMessageId": about.message_id,
    }))
}

pub fn social_tools() -> Vec<Tool> {
    let hiding_tool = |hidden: bool| {
        record_tool(Tool {
            name: if hidden { "social-comments.hide" } else { "social-comments.unhide" },
            title: if hidden { "Hide a comment on a post" } else { "Show a hidden comment again" },
            description: if hidden {
                "Hides a social comment on its post, so only its writer and their friends see it, and marks it hidden in the conversation."
            } else {
                "Shows a hidden social comment on its post again."
            },
            input: z::object([("messageId", id())]),
            output: message(),
            tables: vec!["messages"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "messageId": EXAMPLE_ID })],
            handler: if hidden { handler(hide) } else { handler(unhide) },
            ..Tool::default()
        })
    };
    vec![
        hiding_tool(true),
        hiding_tool(false),
        record_tool(Tool {
            name: "social-comments.post.get",
            title: "Read the post a comment is on",
            description: "For a comment on a post (Facebook, Instagram), or a reply to one: the post as its network shows it now, with the Channel account's own token: its text or caption (at most 500 characters), its picture or its video's thumbnail, and where it opens on the network; on Facebook also where the comment opens, which shows who wrote it. A post the network no longer gives (deleted, out of the account's reach) or could not be asked for answers found false, with where it opens when that is known without it. The network's answer is kept for a few minutes; the picture's address expires at the network and is never stored.",
            input: z::object([("messageId", id())]),
            output: comment_post(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "messageId": EXAMPLE_ID })],
            handler: handler(post),
            ..Tool::default()
        }),
    ]
}
