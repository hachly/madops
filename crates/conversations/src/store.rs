// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::front::erasing::{CALL_RECORDINGS, is_on};
use madops_base::json::{iso_ms, js_cmp};
use madops_base::kit::{hide_secrets, hide_secrets_in, with_code};
use madops_base::record::access::contact_sight;
use madops_base::record::hooks::{MergeCheck, RecordMerge, seen_ids, sight_of};
use madops_base::record::merge::unopened;
use madops_base::record::state::{Taken, find_records, hold_records, lock_records, take_again};
use madops_base::record::{Place, acting_user, db_of, iso, not_found};
use madops_base::seams::engine::awaiting_provider;
use madops_base::shared::{
    HIDDEN_ADDRESS, HiddenAddresses, hidden_addresses, normalise_email, without_addresses,
    without_copy_addresses,
};
use madops_base::shared::words::in_every_language;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::visibility::RecordVisibility;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::rules_of;
use crate::fold::{fold_into, foldable};
use crate::moving::hand_over_all;
use crate::objects::{CONVERSATION, MESSAGE, change_object, log_object, set_of};
use crate::schemas::{MESSAGE_STATUSES, SHARED_KINDS};
use crate::util::{Row, arr, get, id_of, int, iso_value, js, ms, one_of, opt_str, place_params, rows_of, s, str_of, strings, text, truthy, unique};
use crate::waiting::{ASK_SQL, DUE_SOON_MINUTES_SQL, OVERDUE_MINUTES_SQL, REPLY_SQL, UNANSWERED_SINCE_SQL, WAITING_SINCE_SQL, answers, lost, lost_sql};
use crate::webhooks::clip;

pub const MODULE: &str = "conversations";
pub const TICKETS: &str = "tickets";

fn push(params: &mut Vec<Param>, value: Param) -> String {
    params.push(value);
    format!("${}", params.len())
}

pub fn visible_sql(
    contact_column: &str,
    visibility: &RecordVisibility,
    params: &mut Vec<Param>,
) -> String {
    let live = format!(
        "EXISTS (SELECT 1 FROM records vr WHERE vr.sub_account_id = $1 AND vr.account_id = $2 AND vr.id = {contact_column} AND vr.deleted_at IS NULL)"
    );
    if !visibility.only_assigned {
        return live;
    }
    let mut named = String::new();
    if let Some(ids) = visibility.record_ids.as_ref().filter(|ids| !ids.is_empty()) {
        let at = push(params, arr(ids));
        named = format!("{contact_column} = ANY ({at}::uuid[])");
    }
    let Some(viewer) = visibility.viewer_id.as_ref() else {
        return if named.is_empty() {
            "FALSE".to_owned()
        } else {
            format!("({live} AND {named})")
        };
    };
    let viewer = push(params, Param::from(viewer.as_str()));
    format!(
        "{live} AND ({}EXISTS (SELECT 1 FROM record_state vs WHERE vs.sub_account_id = $1 AND vs.account_id = $2 AND vs.record_id = {contact_column} AND vs.owner_id = {viewer})
    OR EXISTS (SELECT 1 FROM record_followers vf WHERE vf.sub_account_id = $1 AND vf.account_id = $2 AND vf.record_id = {contact_column} AND vf.user_id = {viewer}))",
        if named.is_empty() { String::new() } else { format!("{named} OR ") }
    )
}

pub async fn seen_contacts(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    contact_ids: &[String],
) -> Result<HashSet<String>, Error> {
    if contact_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let live: Vec<_> = find_records(db, place, &unique(contact_ids.iter().cloned()), false)
        .await?
        .into_values()
        .filter(|r| r.deleted_at.is_none())
        .collect();
    Ok(seen_ids(ctx, place, &live).await?.into_iter().collect())
}

pub fn ticket_shares(message: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM tickets st JOIN records sr ON sr.sub_account_id = st.sub_account_id AND sr.account_id = st.account_id AND sr.id = st.id AND sr.deleted_at IS NULL
      WHERE st.sub_account_id = {message}.sub_account_id AND st.account_id = {message}.account_id AND st.conversation_id = {message}.conversation_id AND {message}.mailbox_id = ANY (st.mailbox_ids)"
    )
}

pub async fn message_sight_sql(
    ctx: &Ctx,
    place: &Place,
    params: &mut Vec<Param>,
) -> Result<String, Error> {
    let sight = sight_of(ctx, place, MESSAGE.kind).await?;
    let Some(where_) = sight.where_ else {
        return Ok("TRUE".to_owned());
    };
    let mut add = |value: Value| push(params, Param::from_value(&value));
    let own = where_(&mut add);
    let Some(me) = acting_user(&ctx.tenant) else {
        return Ok(format!("({own})"));
    };
    let me = add(json!(me));
    Ok(format!("({own} OR {} AND st.assignee_id = {me}))", ticket_shares("m")))
}

pub async fn everyone_sight_sql(
    ctx: &Ctx,
    place: &Place,
    params: &mut Vec<Param>,
) -> Result<String, Error> {
    let mut everyone = ctx.clone();
    everyone.tenant.principal = Principal::new(PrincipalKind::System, "conversations.everyone");
    message_sight_sql(&everyone, place, params).await
}

pub async fn conversation_sight_sql(
    ctx: &Ctx,
    place: &Place,
    params: &mut Vec<Param>,
) -> Result<String, Error> {
    Ok(conversation_sight_from(
        &message_sight_sql(ctx, place, params).await?,
    ))
}

const OF_CONVERSATION: &str = "m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id";
pub const MAILBOX_MAIL: &str = "m.mailbox_id IS NOT NULL AND m.author_kind IS NULL";
static SYNCED: LazyLock<String> =
    LazyLock::new(|| format!("{MAILBOX_MAIL} AND m.deleted_at IS NULL"));

pub fn conversation_sight_from(sight: &str) -> String {
    if sight == "TRUE" {
        return "TRUE".to_owned();
    }
    format!(
        "(c.last_message_id IS NOT NULL
    OR c.id IN (SELECT m.conversation_id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND {MAILBOX_MAIL} AND {sight})
    OR NOT EXISTS (SELECT 1 FROM messages m WHERE {OF_CONVERSATION} AND {MAILBOX_MAIL})
    OR EXISTS (SELECT 1 FROM messages m WHERE {OF_CONVERSATION} AND NOT ({MAILBOX_MAIL})))"
    )
}

pub fn unread_sql_from(sight: &str) -> String {
    format!(
        "(c.unread_count > 0 OR c.id IN ({}))",
        synced_unread_from(sight)
    )
}

pub fn synced_unread_from(sight: &str) -> String {
    format!(
        "SELECT m.conversation_id FROM messages m JOIN conversations u ON u.sub_account_id = m.sub_account_id AND u.account_id = m.account_id AND u.id = m.conversation_id
    WHERE m.sub_account_id = $1 AND m.account_id = $2 AND {} AND m.direction = 'inbound'
      AND coalesce(m.taken_at, m.at) > coalesce(u.read_at, '-infinity'::timestamptz) AND {sight}",
        *SYNCED
    )
}

#[derive(Clone, Debug)]
pub struct Synced {
    pub unread: i64,
    pub at: i64,
    pub newest: Row,
}

pub async fn synced_seen(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ids: &[String],
) -> Result<HashMap<String, Synced>, Error> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut params = place_params(place);
    params.push(arr(ids));
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let sql = format!(
        "SELECT DISTINCT ON (m.conversation_id) m.*,
       count(*) FILTER (WHERE m.direction = 'inbound' AND coalesce(m.taken_at, m.at) > coalesce(c.read_at, '-infinity'::timestamptz)) OVER (PARTITION BY m.conversation_id) AS synced_unread
     FROM messages m JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id
     WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = ANY ($3::uuid[]) AND {} AND {sight}
     ORDER BY m.conversation_id, m.at DESC, m.id DESC",
        *SYNCED
    );
    for mut r in rows_of(db, &sql, &params).await? {
        let unread = r
            .shift_remove("synced_unread")
            .map_or(0, |v| crate::util::num_of(&v) as i64);
        let at = ms(&r, "at").unwrap_or(0);
        out.insert(
            s(&r, "conversation_id"),
            Synced {
                unread,
                at,
                newest: r,
            },
        );
    }
    Ok(out)
}

pub async fn seen_message_ids(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ids: &[String],
) -> Result<HashSet<String>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let mut params = place_params(place);
    params.push(arr(ids));
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    if sight == "TRUE" {
        return Ok(ids.iter().cloned().collect());
    }
    let found = rows_of(db, &format!("SELECT m.id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND {sight}"), &params).await?;
    Ok(found.iter().map(id_of).collect())
}

pub async fn sees_contact(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    contact_id: &str,
) -> Result<bool, Error> {
    Ok(seen_contacts(ctx, db, place, &[contact_id.to_owned()])
        .await?
        .contains(contact_id))
}

pub fn id_params(place: &Place, id: &str) -> Vec<Param> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    params
}

pub async fn visible_conversation(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    id: &str,
    lock: bool,
    trash: bool,
) -> Result<Row, Error> {
    let row = one_of(db, &format!("SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }), &id_params(place, id)).await?;
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null() || trash) else {
        return Err(not_found().into());
    };
    if !sees_contact(ctx, db, place, &s(&row, "contact_id")).await? {
        return Err(not_found().into());
    }
    let mut params = id_params(place, id);
    let sight = conversation_sight_sql(ctx, place, &mut params).await?;
    if sight != "TRUE" && one_of(db, &format!("SELECT 1 FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND {sight}"), &params).await?.is_none() {
        return Err(not_found().into());
    }
    Ok(row)
}

pub async fn conversations_seen(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    let mut params = place_params(place);
    params.push(arr(ids));
    let live = visible_sql("c.contact_id", &ctx.visibility, &mut params);
    let sight = conversation_sight_sql(ctx, place, &mut params).await?;
    let sql = format!("SELECT c.id FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = ANY ($3::uuid[]) AND {live} AND {sight}");
    Ok(rows_of(db_of(ctx)?, &sql, &params).await?.iter().map(id_of).collect())
}

pub async fn hold_contact_to_send(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    contact_id: &str,
) -> Result<(), Error> {
    if ctx.via.is_empty() {
        return hold_records(db, place, &[contact_id.to_owned()]).await;
    }
    db.execute("SAVEPOINT hold_to_send", &[]).await?;
    if let Err(error) = db.query("SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR SHARE NOWAIT", &id_params(place, contact_id)).await {
        db.execute("ROLLBACK TO SAVEPOINT hold_to_send", &[]).await?;
        db.execute("RELEASE SAVEPOINT hold_to_send", &[]).await?;
        if error.code() == Some("55P03") {
            return Ok(());
        }
        return Err(error.into());
    }
    db.execute("RELEASE SAVEPOINT hold_to_send", &[]).await?;
    Ok(())
}

pub async fn queue_for_contact(db: &Db, contact_id: &str) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('conversations.contact:' || $1, 0))", &[Param::from(contact_id)]).await?;
    Ok(())
}

pub async fn conversation_under_contact(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    id: &str,
    busy: &str,
) -> Result<Row, Error> {
    take_again(
        db,
        busy,
        || async move {
            let contact_id = s(
                &visible_conversation(ctx, db, place, id, false, false).await?,
                "contact_id",
            );
            hold_contact_to_send(ctx, db, place, &contact_id).await?;
            let named = visible_conversation(ctx, db, place, id, false, false).await?;
            if s(&named, "contact_id") != contact_id {
                return Ok(Taken::MovedSince);
            }
            queue_for_contact(db, &contact_id).await?;
            if unproven_chat(&named)
                && let Some(own) = live_conversation_of(db, place, &contact_id, false).await?
            {
                lock_conversations(db, place, &[id_of(&named), id_of(&own)]).await?;
            }
            let locked = visible_conversation(ctx, db, place, id, true, false).await?;
            Ok(if s(&locked, "contact_id") == contact_id {
                Taken::Done(locked)
            } else {
                Taken::MovedSince
            })
        },
        None,
    )
    .await
}

pub async fn newest_holder(
    db: &Db,
    place: &Place,
    ids: &[String],
) -> Result<Option<String>, Error> {
    let mut params = place_params(place);
    params.push(arr(ids));
    let ranked = rows_of(
        db,
        "SELECT contact_id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY last_activity_at DESC LIMIT 1",
        &params,
    )
    .await?;
    Ok(ranked
        .first()
        .map(|r| s(r, "contact_id"))
        .or_else(|| ids.first().cloned()))
}

pub fn unproven_chat(conversation: &Row) -> bool {
    !truthy(conversation, "contact_verified") && s(conversation, "channel") == "live-chat"
}

pub async fn live_conversation_of(db: &Db, place: &Place, contact_id: &str, lock: bool) -> Result<Option<Row>, Error> {
    newest_conversation_of(db, place, contact_id, lock, "(c.contact_verified OR c.channel <> 'live-chat')").await
}

pub const NOT_TYPED_KNOWN: &str = "(c.contact_verified OR c.channel <> 'live-chat' OR NOT EXISTS (SELECT 1 FROM channel_handles h
         JOIN messages m ON m.sub_account_id = h.sub_account_id AND m.account_id = h.account_id AND m.channel_account_id = h.channel_account_id AND m.from_address = h.handle AND m.direction = 'inbound'
        WHERE h.sub_account_id = $1 AND h.account_id = $2 AND (h.typed_known OR h.contact_id <> c.contact_id) AND m.conversation_id = c.id))";

pub async fn any_conversation_of(db: &Db, place: &Place, contact_id: &str, lock: bool, typed_known: bool) -> Result<Option<Row>, Error> {
    newest_conversation_of(db, place, contact_id, lock, if typed_known { "TRUE" } else { NOT_TYPED_KNOWN }).await
}

async fn newest_conversation_of(db: &Db, place: &Place, contact_id: &str, lock: bool, only: &str) -> Result<Option<Row>, Error> {
    if lock {
        queue_for_contact(db, contact_id).await?;
    }
    one_of(
        db,
        &format!(
            "SELECT * FROM conversations c WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND post_id IS NULL AND deleted_at IS NULL AND {only}
       ORDER BY contact_verified DESC, last_activity_at DESC, id DESC LIMIT 1 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &id_params(place, contact_id),
    )
    .await
}

pub async fn lock_conversations(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<Row>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut params = place_params(place);
    params.push(arr(&unique(ids.iter().cloned())));
    rows_of(db, "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE", &params).await
}

fn newest_first(a: &Row, b: &Row) -> std::cmp::Ordering {
    let at = |r: &Row| ms(r, "last_activity_at").unwrap_or(0);
    let diff = at(b) - at(a);
    if diff != 0 {
        return diff.cmp(&0);
    }
    js_cmp(&id_of(b), &id_of(a))
}

pub async fn chat_conversations(
    db: &Db,
    place: &Place,
    channel_account_id: &str,
    handle: &str,
    contact_id: Option<&str>,
) -> Result<Vec<Row>, Error> {
    let own = |among: Option<Vec<String>>| async move {
        let mut params = place_params(place);
        params.extend([
            Param::from(channel_account_id),
            Param::from(handle),
            Param::from(contact_id),
            among.map_or(Param::Null, |a| arr(&a)),
        ]);
        rows_of(
            db,
            "SELECT c.id FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND ($5::uuid IS NULL OR c.contact_id = $5) AND c.post_id IS NULL AND c.deleted_at IS NULL
         AND ($6::uuid[] IS NULL OR c.id = ANY ($6::uuid[]))
         AND EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id
                       AND m.channel_account_id = $3 AND m.direction = 'inbound' AND m.from_address = $4)
         AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id
                           AND m.direction = 'inbound' AND (m.channel_account_id IS DISTINCT FROM $3 OR m.from_address IS DISTINCT FROM $4))",
            &params,
        )
        .await
    };
    let first: Vec<String> = own(None).await?.iter().map(id_of).collect();
    let locked = lock_conversations(db, place, &first).await?;
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    let still: HashSet<String> = own(Some(locked.iter().map(id_of).collect()))
        .await?
        .iter()
        .map(id_of)
        .collect();
    let mut out: Vec<Row> = locked
        .into_iter()
        .filter(|r| still.contains(&id_of(r)))
        .collect();
    out.sort_by(newest_first);
    Ok(out)
}

async fn post_conversation_of(
    db: &Db,
    place: &Place,
    contact_id: &str,
    channel_account_id: Option<&str>,
    post_id: &str,
) -> Result<Option<Row>, Error> {
    let mut params = id_params(place, contact_id);
    params.extend([Param::from(channel_account_id), Param::from(post_id)]);
    one_of(
        db,
        "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND channel_account_id IS NOT DISTINCT FROM $4 AND post_id = $5 AND deleted_at IS NULL
       ORDER BY last_activity_at DESC, id DESC LIMIT 1 FOR UPDATE",
        &params,
    )
    .await
}

#[derive(Clone, Debug, Default)]
pub struct ConversationExtra {
    pub contact_verified: Option<bool>,
    pub also_matched: Option<Vec<String>>,
    pub post_id: Option<String>,
    pub chat_handle: Option<String>,
}

pub async fn conversation_for(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    contact_id: &str,
    channel: &str,
    channel_account_id: Option<&str>,
    extra: &ConversationExtra,
) -> Result<(Row, bool), Error> {
    queue_for_contact(db, contact_id).await?;
    let post_id = extra.post_id.as_deref();
    let unproven = match (
        extra.contact_verified,
        extra.chat_handle.as_deref(),
        channel_account_id,
    ) {
        (Some(false), Some(handle), Some(account)) => Some((account, handle)),
        _ => None,
    };
    let found = if let Some(post) = post_id {
        post_conversation_of(db, place, contact_id, channel_account_id, post).await?
    } else if let Some((account, handle)) = unproven {
        chat_conversations(db, place, account, handle, Some(contact_id))
            .await?
            .into_iter()
            .next()
    } else if extra.contact_verified == Some(false) {
        None
    } else {
        live_conversation_of(db, place, contact_id, true).await?
    };
    if let Some(found) = found {
        if post_id.is_some()
            || extra.contact_verified != Some(true)
            || get(&found, "contact_verified") == &Value::Bool(true)
        {
            return Ok((found, false));
        }
    }
    let mut params = place_params(place);
    params.extend([
        Param::from(madops_base::ids::new_id()),
        Param::from(contact_id),
        Param::from(channel),
        Param::from(channel_account_id),
        Param::from(extra.contact_verified.unwrap_or(true)),
        arr(extra.also_matched.as_deref().unwrap_or(&[])),
        Param::from(post_id),
    ]);
    let row = one_of(
        db,
        "INSERT INTO conversations (sub_account_id, account_id, id, contact_id, channel, channel_account_id, contact_verified, also_matched_contact_ids, post_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8::uuid[], $9) RETURNING *",
        &params,
    )
    .await?
    .ok_or_else(|| Error::other("a new conversation came back empty"))?;
    log_object(ctx, &CONVERSATION, None, &row);
    Ok((row, true))
}

pub async fn follow_contact(db: &Db, place: &Place, conversation: &Row) -> Result<(), Error> {
    let mut args = id_params(place, &id_of(conversation));
    args.push(Param::from(s(conversation, "contact_id")));
    db.execute("UPDATE messages SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND contact_id <> $4", &args).await?;
    db.execute("UPDATE tickets SET contact_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 AND contact_id <> $4", &args).await?;
    db.execute(
        "UPDATE channel_handles h SET contact_id = $4
     FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.direction = 'inbound'
       AND h.sub_account_id = m.sub_account_id AND h.account_id = m.account_id AND h.channel_account_id = m.channel_account_id AND h.handle = m.from_address AND h.contact_id <> $4",
        &args,
    )
    .await?;
    Ok(())
}

pub async fn follow_contact_merge(
    ctx: &Ctx,
    place: &Place,
    merge: &RecordMerge,
) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let seen = rows_of(db, "SELECT id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", &id_params(place, &merge.merged_id)).await?;
    let mut ids: Vec<String> = seen.iter().map(id_of).collect();
    let kept = live_conversation_of(db, place, &merge.kept_id, false).await?.filter(foldable).map(|r| id_of(&r));
    ids.extend(kept.clone());
    let locked = lock_conversations(db, place, &ids).await?;
    let mut into = locked.iter().find(|r| Some(id_of(r)) == kept && s(r, "contact_id") == merge.kept_id && foldable(r)).cloned();
    let moved: Vec<Row> = locked.into_iter().filter(|r| s(r, "contact_id") == merge.merged_id).collect();
    let now = database_now(db).await?;
    let mut moved = hand_over_all(ctx, db, place, &moved, &merge.merged_id, &merge.kept_id, &iso_ms(now)).await?;
    moved.sort_by_key(id_of);
    for after in moved {
        if let Some(target) = into.as_ref().filter(|_| foldable(&after)) {
            into = Some(fold_into(ctx, db, place, &after, target, now).await?);
        }
    }
    Ok(())
}

pub async fn check_messages_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<MergeCheck, Error> {
    let mut check = MergeCheck::default();
    if merge.kind != "contact" {
        return Ok(check);
    }
    let mut params = id_params(place, &merge.merged_id);
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let found = one_of(
        db_of(ctx)?,
        &format!(
            "SELECT count(*) FILTER (WHERE m.kind NOT IN ('call', 'voicemail')) AS messages, count(*) FILTER (WHERE m.kind IN ('call', 'voicemail')) AS calls FROM messages m
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND m.deleted_at IS NULL AND {sight}"
        ),
        &params,
    )
    .await?
    .unwrap_or_default();
    for what in ["messages", "calls"] {
        check.moves.insert(what.to_owned(), int(&found, what));
    }
    Ok(check)
}

#[derive(Clone, Debug, Default)]
pub struct NewMessage {
    pub id: Option<String>,
    pub conversation_id: String,
    pub contact_id: String,
    pub kind: String,
    pub direction: String,
    pub channel: String,
    pub channel_account_id: Option<String>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub code: Option<String>,
    pub subject: Option<String>,
    pub body: String,
    pub html: Option<String>,
    pub status: String,
    pub status_detail: Option<String>,
    pub status_reason: Option<String>,
    pub reply_to: Option<String>,
    pub purpose: Option<String>,
    pub at: Option<String>,
    pub scheduled_for: Option<String>,
    pub author: Option<(String, String)>,
    pub written_by_ai: bool,
    pub social_comment: Option<Value>,
    pub in_reply_to: Option<Value>,
    pub shared: Option<Value>,
    pub provider_tag: Option<String>,
    pub ticket_id: Option<String>,
    pub template_id: Option<String>,
    pub variables: Option<Value>,
    pub attachment_ids: Vec<String>,
    pub mention_ids: Vec<String>,
    pub unreached_mention_ids: Vec<String>,
    pub external_id: Option<String>,
    pub reply_kind: Option<String>,
    pub call: Option<Value>,
    pub mailbox_id: Option<String>,
    pub bulk_job_id: Option<String>,
    pub taken_at: Option<String>,
    pub authentication: Option<Value>,
    pub still_due: Option<Value>,
    pub rating: Option<Value>,
    pub not_sent_to: Vec<Value>,
    pub sent_from_here: bool,
    pub sender_picked: bool,
}

fn json_or_null(value: &Option<Value>) -> Param {
    match value {
        Some(v) if madops_base::js::truthy(v) => js(v),
        _ => Param::Null,
    }
}

pub async fn insert_message(
    db: &Db,
    place: &Place,
    m: &NewMessage,
    now: i64,
) -> Result<Option<Row>, Error> {
    let at = m.at.clone().unwrap_or_else(|| iso_ms(now));
    let history = json!([{ "status": m.status, "at": iso_ms(now) }]);
    let masks = m.kind == "message";
    let mask = |text: &str| {
        if masks {
            hide_secrets(text)
        } else {
            text.to_owned()
        }
    };
    let body = mask(&m.body);
    let html = m.html.as_deref().map(mask);
    let subject = m.subject.as_deref().map(mask);
    let keeps = masks && m.direction == "outbound" && m.sent_from_here;
    let sent = |text: &str| with_code(text, m.code.as_deref());
    let (send_body, send_html) = (sent(&m.body), m.html.as_deref().map(sent));
    let mut params = place_params(place);
    params.extend([
        Param::from(m.id.clone().unwrap_or_else(madops_base::ids::new_id)),
        Param::from(m.conversation_id.as_str()),
        Param::from(m.contact_id.as_str()),
        Param::from(m.kind.as_str()),
        Param::from(m.direction.as_str()),
        Param::from(m.channel.as_str()),
        Param::from(m.channel_account_id.as_deref()),
        Param::from(m.from.as_deref()),
        arr(&m.to),
        arr(&m.cc),
        arr(&m.bcc),
        Param::from(subject.as_deref()),
        Param::from(body.as_str()),
        Param::from(html.as_deref()),
        Param::from(m.status.as_str()),
        Param::from(m.status_detail.as_deref()),
        js(&history),
        Param::from(m.reply_to.as_deref()),
        Param::from(m.purpose.as_deref()),
        Param::from(at.as_str()),
        Param::from(m.scheduled_for.as_deref()),
        Param::from(m.author.as_ref().map(|a| a.0.as_str())),
        Param::from(m.author.as_ref().map(|a| a.1.as_str())),
        Param::from(m.written_by_ai),
        json_or_null(&m.social_comment),
        json_or_null(&m.in_reply_to),
        Param::from(m.provider_tag.as_deref()),
        Param::from(m.ticket_id.as_deref()),
        Param::from(m.template_id.as_deref()),
        json_or_null(&m.variables),
        arr(&m.attachment_ids),
        arr(&m.mention_ids),
        arr(&m.unreached_mention_ids),
        Param::from(m.external_id.as_deref()),
        Param::from(m.reply_kind.as_deref()),
        json_or_null(&m.call),
        Param::from(m.mailbox_id.as_deref()),
        Param::from(m.bulk_job_id.as_deref()),
        Param::from(m.taken_at.as_deref()),
        json_or_null(&m.authentication),
        json_or_null(&m.still_due),
        m.rating.as_ref().map_or(Param::Null, Param::from_value),
        Param::from((keeps && body != send_body).then_some(send_body)),
        Param::from(send_html.filter(|h| keeps && html.as_ref() != Some(h))),
        Param::from(m.status_reason.as_deref()),
        js(&Value::Array(m.not_sent_to.clone())),
        Param::from(m.sender_picked),
        json_or_null(&m.shared),
    ]);
    one_of(
        db,
        "INSERT INTO messages (sub_account_id, account_id, id, conversation_id, contact_id, kind, direction, channel, channel_account_id, from_address,
       to_addresses, cc, bcc, subject, body, html, status, status_detail, status_history, reply_to, purpose, at, scheduled_for, author_kind, author_id,
       written_by_ai, social_comment, in_reply_to, provider_tag, ticket_id, template_id, variables, attachment_ids, mention_ids, unreached_mention_ids,
       external_id, reply_kind, call, mailbox_id, bulk_job_id, taken_at, authentication, still_due, rating, send_body, send_html, status_reason, copies_not_sent, sender_picked, shared)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::text[], $12::text[], $13::text[], $14, $15, $16, $17, $18, $19::jsonb, $20, $21, $22, $23, $24, $25,
       $26, $27::jsonb, $28::jsonb, $29, $30, $31, $32::jsonb, $33::uuid[], $34::uuid[], $35::uuid[], $36, $37, $38::jsonb, $39, $40, $41, $42::jsonb, $43::jsonb, $44, $45, $46, $47, $48::jsonb, $49, $50::jsonb)
     ON CONFLICT (sub_account_id, account_id, channel_account_id, external_id) WHERE external_id IS NOT NULL DO NOTHING
     RETURNING *",
        &params,
    )
    .await
}

pub fn send_text_of(message: &Row) -> (String, Option<String>) {
    let pick = |a: &str, b: &str| {
        let first = get(message, a);
        if first.is_null() {
            get(message, b).clone()
        } else {
            first.clone()
        }
    };
    let body = match pick("send_body", "body") {
        Value::String(s) => s,
        _ => String::new(),
    };
    let html = match pick("send_html", "html") {
        Value::String(s) => Some(s),
        _ => None,
    };
    (body, html)
}

pub async fn forget_send_text(db: &Db, place: &Place, ids: &[String]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut params = place_params(place);
    params.push(arr(ids));
    db.execute(
        "UPDATE messages SET send_body = NULL, send_html = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND (send_body IS NOT NULL OR send_html IS NOT NULL)",
        &params,
    )
    .await?;
    Ok(())
}

pub async fn message_row(
    db: &Db,
    place: &Place,
    id: &str,
    lock: bool,
) -> Result<Option<Row>, Error> {
    one_of(
        db,
        &format!(
            "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &id_params(place, id),
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationLock {
    KeyShare,
    Update,
}

#[derive(Clone, Copy, Debug)]
pub struct Take<'a> {
    pub busy: &'a str,
    pub lock_contacts: bool,
    pub conversations: ConversationLock,
}

impl<'a> Take<'a> {
    pub fn new(busy: &'a str) -> Self {
        Self {
            busy,
            lock_contacts: false,
            conversations: ConversationLock::KeyShare,
        }
    }
}

pub async fn take_messages(
    db: &Db,
    place: &Place,
    ids: &[String],
    how: Take<'_>,
) -> Result<Vec<Row>, Error> {
    let unique_ids = unique(ids.iter().cloned());
    if unique_ids.is_empty() {
        return Ok(Vec::new());
    }
    let named = || {
        let mut params = place_params(place);
        params.push(arr(&unique_ids));
        async move {
            rows_of(db, "SELECT id, contact_id, conversation_id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &params).await
        }
    };
    take_again(
        db,
        how.busy,
        || async {
            let seen = named().await?;
            if seen.is_empty() {
                return Ok(Taken::Done(Vec::new()));
            }
            let contact_of: HashMap<String, String> = seen.iter().map(|m| (id_of(m), s(m, "contact_id"))).collect();
            let moved = |now: &[Row]| now.iter().any(|m| contact_of.get(&id_of(m)).is_some_and(|c| *c != s(m, "contact_id")));
            let contacts = unique(seen.iter().map(|m| s(m, "contact_id")));
            if how.lock_contacts {
                lock_records(db, place, &contacts).await?;
            } else {
                hold_records(db, place, &contacts).await?;
            }
            if moved(&named().await?) {
                return Ok(Taken::MovedSince);
            }
            let mut params = place_params(place);
            params.push(arr(&unique(seen.iter().map(|m| s(m, "conversation_id")))));
            db.query(
                &format!(
                    "SELECT id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id {}",
                    if how.conversations == ConversationLock::Update { "FOR UPDATE" } else { "FOR KEY SHARE" }
                ),
                &params,
            )
            .await?;
            let mut params = place_params(place);
            params.push(arr(&seen.iter().map(id_of).collect::<Vec<_>>()));
            let locked = rows_of(db, "SELECT * FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE", &params).await?;
            if moved(&locked) {
                return Ok(Taken::MovedSince);
            }
            Ok(Taken::Done(locked))
        },
        None,
    )
    .await
}

pub async fn take_message(
    db: &Db,
    place: &Place,
    id: &str,
    how: Take<'_>,
) -> Result<Option<Row>, Error> {
    Ok(take_messages(db, place, &[id.to_owned()], how)
        .await?
        .into_iter()
        .find(|m| id_of(m) == id))
}

pub async fn visible_message(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    id: &str,
    lock: bool,
) -> Result<Row, Error> {
    let Some(row) = message_row(db, place, id, lock)
        .await?
        .filter(|r| get(r, "deleted_at").is_null())
    else {
        return Err(not_found().into());
    };
    if !sees_contact(ctx, db, place, &s(&row, "contact_id")).await? {
        return Err(not_found().into());
    }
    if !seen_message_ids(ctx, db, place, &[id_of(&row)])
        .await?
        .contains(&id_of(&row))
    {
        return Err(not_found().into());
    }
    let conversation = one_of(db, "SELECT deleted_at FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &id_params(place, &s(&row, "conversation_id"))).await?;
    if conversation.is_none_or(|c| !get(&c, "deleted_at").is_null()) {
        return Err(not_found().into());
    }
    Ok(row)
}

pub async fn closed_on_a_question(db: &Db, place: &Place, ids: &[String], left: Option<&str>) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.extend([arr(ids), Param::from(left)]);
    rows_of(
        db,
        &format!(
            "SELECT c.* FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.status = 'closed' AND c.deleted_at IS NULL
      AND c.contact_id IN (SELECT m.contact_id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]))
      AND EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND m.at >= {since}
        AND (m.conversation_id = c.id OR EXISTS (SELECT 1 FROM messages n WHERE n.sub_account_id = $1 AND n.account_id = $2 AND n.conversation_id = c.id AND n.direction = 'internal'
              AND n.in_reply_to = jsonb_build_object('kind', 'answer', 'externalId', m.id)))
        AND EXISTS (SELECT 1 FROM messages o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = m.id AND ({ask} OR (o.direction = 'outbound' AND {lost} AND {answer})))
        AND NOT EXISTS (SELECT 1 FROM messages o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.conversation_id = $4::uuid AND o.at > m.at AND {reply}))
     ORDER BY c.id FOR NO KEY UPDATE OF c",
            since = *UNANSWERED_SINCE_SQL,
            ask = *ASK_SQL,
            lost = lost_sql("o"),
            answer = answers("o"),
            reply = *REPLY_SQL
        ),
        &params,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn set_status(
    ctx: Option<&Ctx>,
    db: &Db,
    place: &Place,
    before: &Row,
    status: &str,
    detail: Option<&str>,
    at: Option<&str>,
    reason: Option<&str>,
) -> Result<Row, Error> {
    let mut history = match get(before, "status_history") {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };
    let at = match at {
        Some(at) => at.to_owned(),
        None => iso_ms(match ctx {
            Some(ctx) => ctx.now(),
            None => database_now(db).await?,
        }),
    };
    history.push(json!({ "status": status, "at": at }));
    let mut params = id_params(place, &id_of(before));
    params.extend([
        Param::from(status),
        Param::from(detail),
        js(&Value::Array(history)),
        Param::from(reason),
    ]);
    let after = one_of(
        db,
        "UPDATE messages SET status = $4, status_detail = $5, status_history = $6::jsonb, status_reason = $7, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *",
        &params,
    )
    .await?
    .ok_or_else(|| Error::other(format!("the message {} is gone", id_of(before))))?;
    if let Some(ctx) = ctx {
        log_object(ctx, &MESSAGE, Some(before), &after);
        if lost(status) && !lost(&s(before, "status")) {
            for closed in closed_on_a_question(db, place, &[id_of(before)], None).await? {
                change_object(ctx, db, place, &CONVERSATION, &closed, &set_of([("status", json!("open"))])).await?;
            }
        }
    }
    Ok(after)
}

fn attachment_out(row: &Row) -> Value {
    json!({
        "id": id_of(row),
        "fileId": opt_str(get(row, "file_id")),
        "fileName": s(row, "file_name"),
        "contentType": s(row, "content_type"),
        "sizeBytes": crate::util::num(row, "size_bytes"),
        "blocked": truthy(row, "blocked"),
    })
}

const PHONE_ENTRIES: [&str; 4] = ["sms", "mms", "whatsapp", "call"];

fn mask_addresses(mut out: Row, hidden: HiddenAddresses) -> Row {
    let channel = s(&out, "channel");
    let kind = s(&out, "kind");
    let direction = s(&out, "direction");
    let email = channel == "email";
    let phone = PHONE_ENTRIES.contains(&channel.as_str()) || kind == "call" || kind == "voicemail";
    if !((email && hidden.email) || (phone && hidden.phone)) || direction == "internal" {
        return out;
    }
    let list = |key: &str| strings(get(&out, key));
    let (to, cc, bcc) = (list("to"), list("cc"), list("bcc"));
    let not_sent_to: Vec<Value> = get(&out, "notSentTo")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let not_sent: Vec<String> = not_sent_to
        .iter()
        .map(|c| str_of(c.get("address").unwrap_or(&Value::Null)))
        .collect();
    let from = get(&out, "from").as_str().map(str::to_owned);
    let reply_to = get(&out, "replyTo").as_str().map(str::to_owned);
    let theirs: Vec<Option<String>> = if direction == "inbound" {
        let mut all = vec![from.clone(), reply_to.clone()];
        if email {
            all.extend(cc.iter().cloned().map(Some));
        }
        all
    } else {
        to.iter()
            .chain(cc.iter())
            .chain(bcc.iter())
            .chain(not_sent.iter())
            .cloned()
            .map(Some)
            .collect()
    };
    let mask = |value: &str| {
        if theirs.iter().any(|t| t.as_deref() == Some(value)) {
            HIDDEN_ADDRESS.to_owned()
        } else {
            value.to_owned()
        }
    };
    let kept = |items: &[Option<String>]| -> Vec<String> {
        items
            .iter()
            .flatten()
            .flat_map(|a| {
                if email {
                    vec![a.clone(), normalise_email(a).unwrap_or_else(|| a.clone())]
                } else {
                    vec![a.clone()]
                }
            })
            .collect()
    };
    let copies = if direction == "outbound" && email {
        kept(
            &cc.iter()
                .chain(bcc.iter())
                .chain(not_sent.iter())
                .cloned()
                .map(Some)
                .collect::<Vec<_>>(),
        )
    } else {
        Vec::new()
    };
    let masked =
        |items: &[String]| Value::Array(items.iter().map(|a| Value::String(mask(a))).collect());
    let detail = get(&out, "statusDetail").as_str().map(|d| {
        let copies_ref: Vec<Option<&str>> = copies.iter().map(|c| Some(c.as_str())).collect();
        let theirs_kept = kept(&theirs);
        let theirs_ref: Vec<Option<&str>> = theirs_kept.iter().map(|c| Some(c.as_str())).collect();
        without_addresses(&without_copy_addresses(d, &copies_ref), &theirs_ref)
    });
    out.insert(
        "from".into(),
        from.map_or(Value::Null, |f| Value::String(mask(&f))),
    );
    out.insert("to".into(), masked(&to));
    out.insert("cc".into(), masked(&cc));
    out.insert("bcc".into(), masked(&bcc));
    out.insert(
        "notSentTo".into(),
        Value::Array(
            not_sent_to
                .iter()
                .map(|copy| {
                    let mut c = crate::util::obj(copy);
                    let address = str_of(c.get("address").unwrap_or(&Value::Null));
                    c.insert("address".into(), Value::String(mask(&address)));
                    Value::Object(c)
                })
                .collect(),
        ),
    );
    out.insert(
        "replyTo".into(),
        reply_to.map_or(Value::Null, |r| Value::String(mask(&r))),
    );
    out.insert(
        "statusDetail".into(),
        detail.map_or(Value::Null, Value::String),
    );
    out
}

const RECEIPTS: &str = "informational:receipts";

static DELIVERY_ADDRESS: LazyLock<(Regex, Regex)> = LazyLock::new(|| {
    let label = in_every_language("server.delivery.address").iter().map(|l| regex::escape(l)).collect::<Vec<_>>().join("|");
    let read = |pattern: String| Regex::new(&pattern).expect("address line pattern");
    (read(format!(r"(?m)^(?:{label})\s?:.*\n?")), read(format!(r"(?s)<tr><td[^>]*>(?:{label})</td><td[^>]*>.*?</td></tr>")))
});

pub fn words_seen(m: &Row, words: &str, hidden_fields: &[String]) -> String {
    if s(m, "purpose") != RECEIPTS || !hidden_fields.iter().any(|f| f == "address") {
        return words.to_owned();
    }
    let (line, row) = &*DELIVERY_ADDRESS;
    row.replace_all(&line.replace_all(words, ""), "").into_owned()
}

pub async fn messages_out(
    db: &Db,
    place: &Place,
    list: &[Row],
    visibility: &RecordVisibility,
) -> Result<Vec<Value>, Error> {
    let hidden = hidden_addresses(&visibility.hidden_fields);
    let originals = originals_of(db, place, list).await?;
    let mut out: Vec<Value> = messages_read(db, place, &[list, &originals].concat())
        .await?
        .into_iter()
        .map(|mut m| {
            let body = words_seen(&m, &s(&m, "body"), &visibility.hidden_fields);
            m.insert("body".into(), json!(body));
            Value::Object(mask_addresses(m, hidden))
        })
        .collect();
    let read = out.split_off(list.len());
    for (m, out) in list.iter().zip(&mut out) {
        let Some(named) = answered_message(m) else { continue };
        let is = |a: &Row| text(a, "channel_account_id") == text(m, "channel_account_id") && ["external_id", "provider_id"].iter().any(|key| get(a, key) == named);
        if let Some(i) = originals.iter().position(is) {
            out["inReplyTo"] = answer_out(m, &originals[i], &read[i]);
        }
    }
    Ok(out)
}

fn answered_message(m: &Row) -> Option<&Value> {
    let about = get(m, "in_reply_to");
    (about["kind"] == "message").then(|| &about["externalId"])
}

async fn originals_of(db: &Db, place: &Place, list: &[Row]) -> Result<Vec<Row>, Error> {
    let (accounts, named): (Vec<String>, Vec<String>) = list.iter().filter_map(|m| Some((text(m, "channel_account_id")?, answered_message(m)?.as_str()?.to_owned()))).unzip();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut params = place_params(place);
    params.extend([arr(&accounts), arr(&named)]);
    let sql = "WITH asked AS (SELECT * FROM unnest($3::uuid[], $4::text[]) AS a (account, named))
               SELECT m.* FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id IN (
                 SELECT o.id FROM asked JOIN messages o ON o.sub_account_id = $1 AND o.account_id = $2 AND o.channel_account_id = asked.account AND o.external_id = asked.named
                 UNION SELECT o.id FROM asked JOIN messages o ON o.sub_account_id = $1 AND o.account_id = $2 AND o.channel_account_id = asked.account AND o.provider_id = asked.named)
                ORDER BY m.at, m.id";
    rows_of(db, sql, &params).await
}

fn is_public(m: &Row) -> bool {
    let comment = get(m, "social_comment");
    get(m, "reply_kind") == "public" || (!comment.is_null() && comment["hidden"] != true)
}

fn answer_out(m: &Row, original: &Row, read: &Value) -> Value {
    let about = get(m, "in_reply_to");
    let mut out = json!({ "kind": about["kind"], "externalId": about["externalId"] });
    let here = text(m, "conversation_id") == text(original, "conversation_id");
    if !here && (get(m, "social_comment").is_null() || !is_public(original)) {
        return out;
    }
    if !get(original, "deleted_at").is_null() || !get(original, "unsent_at").is_null() {
        out["gone"] = json!(true);
        return out;
    }
    let words = read["body"].as_str().unwrap_or_default();
    let part = about["quote"].as_str().filter(|part| !part.is_empty() && words.contains(part)).unwrap_or(words);
    out["quote"] = json!(clip(Some(part.to_owned())).unwrap_or_default());
    if !here {
        return out;
    }
    out["message"] = ["id", "direction", "author", "writtenByAi", "aiAgentName", "shared", "attachments"].iter().map(|key| ((*key).to_owned(), read[*key].clone())).collect::<Map<_, _>>().into();
    out
}

static WRITTEN_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("pattern")
});
static WRITTEN_PHONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\+[1-9][0-9]{6,14}").expect("pattern"));

pub fn message_logged_as(snapshot: &Value, hidden: &HashSet<String>) -> Value {
    let Value::Object(state) = snapshot else {
        return snapshot.clone();
    };
    let Some(Value::String(detail)) = state.get("statusDetail") else {
        return snapshot.clone();
    };
    if state.get("direction") == Some(&Value::String("internal".into())) {
        return snapshot.clone();
    }
    let channel = state.get("channel").and_then(Value::as_str).unwrap_or("");
    let phone = PHONE_ENTRIES.contains(&channel) || state.get("call").is_some_and(|c| !c.is_null());
    let written = if channel == "email" && hidden.contains("email") {
        &*WRITTEN_EMAIL
    } else if phone && hidden.contains("phone") {
        &*WRITTEN_PHONE
    } else {
        return snapshot.clone();
    };
    let mut addresses = unique(written.find_iter(detail).map(|m| m.as_str().to_owned()));
    addresses
        .sort_by(|a, b| madops_base::shared::js::len16(b).cmp(&madops_base::shared::js::len16(a)));
    let refs: Vec<Option<&str>> = addresses.iter().map(|a| Some(a.as_str())).collect();
    let mut out = state.clone();
    out.insert(
        "statusDetail".into(),
        Value::String(without_copy_addresses(detail, &refs)),
    );
    Value::Object(out)
}

pub const AWAITING_PROVIDER: &str = "awaiting-provider";

pub fn awaiting_words(channel: &str) -> String {
    format!(
        "Handed to {}, which has not yet confirmed it took it. It is checked again, never sent twice.",
        rules_of(channel).map_or("the provider", |r| r.name.as_str())
    )
}

fn shared_out(raw: &Value) -> Value {
    let Value::Object(shared) = raw else {
        return Value::Null;
    };
    let Some(kind) = shared
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| SHARED_KINDS.contains(k))
    else {
        return Value::Null;
    };
    let mut out = json!({
        "kind": kind,
        "title": opt_str(shared.get("title").unwrap_or(&Value::Null)),
        "url": shared.get("url").and_then(Value::as_str).filter(|u| u.starts_with("https://")).map_or(Value::Null, |u| Value::String(u.to_owned())),
    });
    if kind == "ad" {
        out["adRef"] = shared["mediaId"].clone();
    }
    out
}

fn reactions_out(raw: &Value) -> Value {
    let Value::Array(items) = raw else {
        return json!([]);
    };
    Value::Array(
        items
            .iter()
            .filter_map(|r| {
                let by = r
                    .get("by")
                    .and_then(Value::as_str)
                    .filter(|b| *b == "contact" || *b == "business")?;
                let emoji = r.get("emoji").and_then(Value::as_str)?;
                Some(json!({ "by": by, "emoji": emoji }))
            })
            .collect(),
    )
}

fn date_iso(text: &str) -> Result<String, Error> {
    madops_base::js::date_parse(text)
        .map(iso_ms)
        .ok_or_else(|| Error::other("Invalid time value"))
}

fn written_by(m: &Row) -> Option<(String, String)> {
    if truthy(m, "author_kind") {
        return Some((s(m, "author_kind"), s(m, "author_id")));
    }
    get(m, "call")["answeredBy"].as_str().map(|id| ("user".to_owned(), id.to_owned()))
}

async fn author_names(db: &Db, place: &Place, list: impl Iterator<Item = &Row>) -> Result<HashMap<String, String>, Error> {
    let ids = unique(list.filter_map(written_by).filter(|(kind, _)| kind == "user").map(|(_, id)| id));
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows_of(db, "SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[Param::from(place.account_id.as_str()), arr(&ids)]).await?;
    Ok(found.iter().map(|user| (id_of(user), s(user, "name"))).collect())
}

fn author_out(m: &Row, names: &HashMap<String, String>) -> Value {
    written_by(m).map_or(Value::Null, |(kind, id)| json!({ "kind": kind, "name": names.get(&id), "id": id }))
}

async fn audio_of(db: &Db, place: &Place, list: &[Row]) -> Result<HashMap<String, bool>, Error> {
    let calls = unique(list.iter().filter_map(|m| get(m, "call")["callId"].as_str().map(str::to_owned)));
    if calls.is_empty() || !is_on(CALL_RECORDINGS) {
        return Ok(HashMap::new());
    }
    let mut params = place_params(place);
    params.push(arr(&calls));
    let sql = "SELECT owner_id, bool_or(deleted_at IS NULL) AS there FROM owned_files WHERE sub_account_id = $1 AND account_id = $2 AND owner_kind IN ('phone-call-recording', 'imported-call') AND owner_id = ANY ($3::uuid[]) GROUP BY 1";
    Ok(rows_of(db, sql, &params).await?.iter().map(|row| (s(row, "owner_id"), truthy(row, "there"))).collect())
}

fn call_with_audio(call: &Value, audio: &HashMap<String, bool>) -> Value {
    let mut call = call.clone();
    let state = call["recordingState"].as_str().unwrap_or_default();
    match call["callId"].as_str().and_then(|id| audio.get(id)) {
        Some(true) if state == "expired" => {
            call["recording"] = json!(true);
            call["recordingState"] = json!("kept");
        }
        Some(false) if state != "not-consented" => {
            call["recording"] = json!(false);
            call["recordingState"] = json!("expired");
        }
        _ => {}
    }
    call
}

async fn messages_read(db: &Db, place: &Place, list: &[Row]) -> Result<Vec<Row>, Error> {
    let ids = unique(list.iter().flat_map(|m| strings(get(m, "attachment_ids"))));
    let mut files: HashMap<String, Value> = HashMap::new();
    if !ids.is_empty() {
        let mut params = place_params(place);
        params.push(arr(&ids));
        for row in rows_of(db, "SELECT id, file_id, file_name, content_type, size_bytes, blocked FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &params).await? {
            files.insert(id_of(&row), attachment_out(&row));
        }
    }
    let queued: Vec<String> = list
        .iter()
        .filter(|m| {
            s(m, "status") == "queued"
                && s(m, "direction") == "outbound"
                && s(m, "kind") == "message"
        })
        .map(id_of)
        .collect();
    let handed = awaiting_provider(db, &queued).await?;
    let names = author_names(db, place, list.iter()).await?;
    let audio = audio_of(db, place, list).await?;
    let mut out = Vec::with_capacity(list.len());
    for m in list {
        let id = id_of(m);
        let social = get(m, "social_comment");
        let history: Vec<Value> = match get(m, "status_history") {
            Value::Array(items) => {
                let mut all = Vec::new();
                for h in items {
                    all.push(json!({ "status": h.get("status").cloned().unwrap_or(Value::Null), "at": date_iso(&str_of(h.get("at").unwrap_or(&Value::Null)))? }));
                }
                all
            }
            _ => Vec::new(),
        };
        let edits: Vec<Value> = match get(m, "edits") {
            Value::Array(items) => items
                .iter()
                .filter_map(|e| {
                    let body = e.get("body").and_then(Value::as_str)?;
                    let at = e.get("at").and_then(Value::as_str)?;
                    madops_base::js::date_parse(at)
                        .map(|ms| json!({ "body": body, "at": iso_ms(ms) }))
                })
                .collect(),
            _ => Vec::new(),
        };
        let awaiting = handed.contains(&id);
        let mut o = Map::new();
        o.insert("id".into(), json!(id));
        o.insert("conversationId".into(), json!(s(m, "conversation_id")));
        o.insert("contactId".into(), json!(s(m, "contact_id")));
        o.insert("kind".into(), get(m, "kind").clone());
        o.insert("direction".into(), get(m, "direction").clone());
        o.insert("channel".into(), json!(s(m, "channel")));
        o.insert(
            "channelAccountId".into(),
            opt_str(get(m, "channel_account_id")),
        );
        o.insert("from".into(), opt_str(get(m, "from_address")));
        o.insert("to".into(), list_or_empty(get(m, "to_addresses")));
        o.insert("cc".into(), list_or_empty(get(m, "cc")));
        o.insert("bcc".into(), list_or_empty(get(m, "bcc")));
        o.insert("notSentTo".into(), list_or_empty(get(m, "copies_not_sent")));
        o.insert("subject".into(), hide_secrets_in(&json!(text(m, "subject").map(unopened))));
        o.insert("body".into(), json!(hide_secrets(&s(m, "body"))));
        o.insert(
            "attachments".into(),
            Value::Array(
                strings(get(m, "attachment_ids"))
                    .iter()
                    .filter_map(|f| files.get(f).cloned())
                    .collect(),
            ),
        );
        o.insert("status".into(), get(m, "status").clone());
        o.insert(
            "statusDetail".into(),
            if awaiting {
                json!(awaiting_words(&s(m, "channel")))
            } else {
                opt_str(get(m, "status_detail"))
            },
        );
        o.insert(
            "statusReason".into(),
            if awaiting {
                json!(AWAITING_PROVIDER)
            } else {
                opt_str(get(m, "status_reason"))
            },
        );
        o.insert("statusHistory".into(), Value::Array(history));
        o.insert("replyTo".into(), opt_str(get(m, "reply_to")));
        o.insert("mailboxId".into(), opt_str(get(m, "mailbox_id")));
        o.insert("purpose".into(), opt_str(get(m, "purpose")));
        o.insert("bulkJobId".into(), opt_str(get(m, "bulk_job_id")));
        o.insert(
            "at".into(),
            json!(madops_base::record::iso_of(get(m, "at"), "at")?),
        );
        o.insert("scheduledFor".into(), iso_value(get(m, "scheduled_for")));
        o.insert("author".into(), author_out(m, &names));
        o.insert("writtenByAi".into(), json!(truthy(m, "written_by_ai")));
        o.insert("aiAgentName".into(), agent_name(m));
        o.insert(
            "comment".into(),
            if madops_base::js::truthy(social) {
                json!({ "postId": social.get("postId").cloned().unwrap_or(Value::Null), "hidden": social.get("hidden").cloned().unwrap_or(Value::Null), "privateReplyId": social.get("privateReplyId").cloned().unwrap_or(Value::Null) })
            } else {
                Value::Null
            },
        );
        o.insert("inReplyTo".into(), get(m, "in_reply_to").clone());
        o.insert("shared".into(), shared_out(get(m, "shared")));
        o.insert("reactions".into(), reactions_out(get(m, "reactions")));
        if let Some(tried) = get(m, "reactions").as_array().and_then(|all| all.iter().find(|r| r["by"] == crate::tools::reactions::REFUSED)) {
            o.insert("reactionRefused".into(), tried["emoji"].clone());
        }
        o.insert("edits".into(), Value::Array(edits));
        o.insert("unsentAt".into(), iso_value(get(m, "unsent_at")));
        o.insert("commentReply".into(), get(m, "reply_kind").clone());
        o.insert("providerTag".into(), opt_str(get(m, "provider_tag")));
        o.insert("authentication".into(), get(m, "authentication").clone());
        o.insert("call".into(), call_with_audio(get(m, "call"), &audio));
        o.insert("rating".into(), get(m, "rating").clone());
        o.insert("ticketId".into(), opt_str(get(m, "ticket_id")));
        o.insert("editedAt".into(), iso_value(get(m, "edited_at")));
        o.insert("deletedAt".into(), iso_value(get(m, "deleted_at")));
        out.push(o);
    }
    Ok(out)
}

fn list_or_empty(value: &Value) -> Value {
    if value.is_null() {
        json!([])
    } else {
        value.clone()
    }
}

pub async fn message_out(
    db: &Db,
    place: &Place,
    row: &Row,
    visibility: &RecordVisibility,
) -> Result<Value, Error> {
    messages_out(db, place, std::slice::from_ref(row), visibility)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::other("a message read back empty"))
}

fn agent_name(m: &Row) -> Value {
    let written = get(m, "ai_info")["agent"]["name"].as_str();
    json!(written.or_else(|| get(m, "call")["aiAgentName"].as_str()))
}

fn call_summary(raw: &Value) -> Value {
    let Value::Object(call) = raw else {
        return Value::Null;
    };
    let Some(direction) = call
        .get("direction")
        .and_then(Value::as_str)
        .filter(|d| *d == "inbound" || *d == "outbound")
    else {
        return Value::Null;
    };
    json!({
        "direction": direction,
        "result": call.get("result").and_then(Value::as_str).unwrap_or(""),
        "durationSeconds": call.get("durationSeconds").filter(|d| d.is_number()).cloned().unwrap_or(Value::Null),
    })
}

struct Wait {
    since: Option<i64>,
    overdue: Option<f64>,
    due_soon: Option<f64>,
}

fn number_or_null(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::Number(n) => n.as_f64(),
        Value::String(s) => Some(madops_base::shared::js::number(s)),
        _ => None,
    }
}

pub async fn conversations_out(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    list: &[Row],
) -> Result<Vec<Value>, Error> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = list.iter().map(id_of).collect();
    let last_ids: Vec<String> = list
        .iter()
        .filter(|c| truthy(c, "last_message_id"))
        .map(|c| s(c, "last_message_id"))
        .collect();
    let mut last: HashMap<String, Row> = HashMap::new();
    if !last_ids.is_empty() {
        let mut params = place_params(place);
        params.push(arr(&last_ids));
        let sight = message_sight_sql(ctx, place, &mut params).await?;
        let mut hidden_ids = HashSet::new();
        for m in rows_of(
            db,
            &format!(
                "SELECT m.id, m.version, m.kind, m.direction, m.body, m.subject, m.purpose, m.at, m.status, m.call, m.written_by_ai, m.ai_info, m.author_kind, m.author_id, m.attachment_ids, m.shared, ({sight}) IS TRUE AS visible
       FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[])"
            ),
            &params,
        )
        .await?
        {
            if truthy(&m, "visible") {
                last.insert(id_of(&m), m);
            } else {
                hidden_ids.insert(id_of(&m));
            }
        }
        let hidden: Vec<&Row> = list
            .iter()
            .filter(|c| {
                truthy(c, "last_message_id") && hidden_ids.contains(&s(c, "last_message_id"))
            })
            .collect();
        if !hidden.is_empty() {
            let mut params = place_params(place);
            params.push(arr(&hidden.iter().map(|c| id_of(c)).collect::<Vec<_>>()));
            let sight = message_sight_sql(ctx, place, &mut params).await?;
            let mut newest: HashMap<String, Row> = HashMap::new();
            for m in rows_of(
                db,
                &format!(
                    "SELECT DISTINCT ON (m.conversation_id) m.* FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = ANY ($3::uuid[]) AND m.deleted_at IS NULL AND {sight}
         ORDER BY m.conversation_id, m.at DESC, m.id DESC"
                ),
                &params,
            )
            .await?
            {
                newest.insert(s(&m, "conversation_id"), m);
            }
            for c in hidden {
                let last_id = s(c, "last_message_id");
                match newest.get(&id_of(c)) {
                    Some(instead) => {
                        last.insert(last_id, instead.clone());
                    }
                    None => {
                        last.remove(&last_id);
                    }
                }
            }
        }
    }
    let synced = synced_seen(ctx, db, place, &ids).await?;
    let names = author_names(db, place, last.values()).await?;
    let hidden_fields = if last.values().any(|m| s(m, "purpose") == RECEIPTS) { contact_sight(ctx, place).await?.hidden_fields } else { Vec::new() };
    let mut tickets: HashMap<String, String> = HashMap::new();
    let mut params = place_params(place);
    params.push(arr(&ids));
    for t in rows_of(
        db,
        "SELECT t.id, t.conversation_id FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = ANY ($3::uuid[]) AND t.status IN ('open', 'waiting') AND r.deleted_at IS NULL",
        &params,
    )
    .await?
    {
        tickets.insert(s(&t, "conversation_id"), id_of(&t));
    }
    let me = acting_user(&ctx.tenant);
    let mut drafts: HashMap<String, Value> = HashMap::new();
    let mut waits: HashMap<String, Wait> = HashMap::new();
    let mut params = place_params(place);
    params.push(arr(&ids));
    params.push(Param::from(me.clone()));
    for w in rows_of(
        db,
        &format!(
            "SELECT c.id, {} AS since, {} AS overdue, {} AS due_soon, d.draft_id, d.body, d.saved_at, d.begun_after
       FROM conversations c
       LEFT JOIN conversation_drafts d ON d.sub_account_id = c.sub_account_id AND d.account_id = c.account_id AND d.conversation_id = c.id
            AND d.user_id = $4 AND d.deleted_at IS NULL AND d.body <> ''
       WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = ANY ($3::uuid[])",
            *WAITING_SINCE_SQL, *OVERDUE_MINUTES_SQL, *DUE_SOON_MINUTES_SQL
        ),
        &params,
    )
    .await?
    {
        waits.insert(id_of(&w), Wait { since: ms(&w, "since"), overdue: number_or_null(get(&w, "overdue")), due_soon: number_or_null(get(&w, "due_soon")) });
        if let (Value::String(body), Some(saved)) = (get(&w, "body"), ms(&w, "saved_at")) {
            drafts.insert(id_of(&w), json!({ "id": s(&w, "draft_id"), "body": body, "savedAt": iso_ms(saved), "suggested": false, "lastMessageId": get(&w, "begun_after") }));
        }
    }
    let now = ctx.now();
    let sla_of = |w: Option<&Wait>| -> &'static str {
        let Some(w) = w else { return "none" };
        let Some(since) = w.since else { return "none" };
        if w.overdue.is_none() && w.due_soon.is_none() {
            return "none";
        }
        let waited = (now - since) as f64 / 60_000.0;
        if w.overdue.is_some_and(|o| waited >= o) {
            return "overdue";
        }
        if w.due_soon.is_some_and(|d| waited >= d) {
            "due-soon"
        } else {
            "within"
        }
    };
    let also: Vec<String> = list
        .iter()
        .flat_map(|c| strings(get(c, "also_matched_contact_ids")))
        .collect();
    let seen = seen_contacts(ctx, db, place, &also).await?;
    let now_iso = iso_ms(now);
    let mut out = Vec::with_capacity(list.len());
    for c in list {
        let id = id_of(c);
        let stored = if truthy(c, "last_message_id") {
            last.get(&s(c, "last_message_id"))
        } else {
            None
        };
        let mine = synced.get(&id);
        let m = match (stored, mine.map(|x| &x.newest)) {
            (None, b) => b,
            (a, None) => a,
            (Some(a), Some(b)) => {
                if ms(b, "at").unwrap_or(0) > ms(a, "at").unwrap_or(0) {
                    Some(b)
                } else {
                    Some(a)
                }
            }
        };
        let activity = ms(c, "last_activity_at").unwrap_or(0);
        let last_message = match m {
            None => Value::Null,
            Some(m) => {
                let mut l = Map::new();
                let body = words_seen(m, &s(m, "body"), &hidden_fields);
                l.insert("id".into(), json!(id_of(m)));
                l.insert("kind".into(), json!(s(m, "kind")));
                l.insert("direction".into(), json!(s(m, "direction")));
                l.insert("body".into(), json!(if madops_base::shared::js::trim(&body).is_empty() { s(m, "subject") } else { body }));
                l.insert(
                    "at".into(),
                    json!(iso(get(m, "at")).unwrap_or_else(|| now_iso.clone())),
                );
                if let Some(status) = get(m, "status")
                    .as_str()
                    .filter(|st| MESSAGE_STATUSES.contains(st))
                {
                    l.insert("status".into(), json!(status));
                }
                l.insert("call".into(), call_summary(get(m, "call")));
                l.insert("byAi".into(), json!(truthy(m, "written_by_ai") || get(m, "call")["byAiAgent"] == true));
                l.insert("aiAgentName".into(), agent_name(m));
                l.insert("author".into(), author_out(m, &names));
                l.insert(
                    "files".into(),
                    json!(strings(get(m, "attachment_ids")).len()),
                );
                l.insert(
                    "shared".into(),
                    shared_out(get(m, "shared"))
                        .get("kind")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                Value::Object(l)
            }
        };
        let last_activity = match mine {
            Some(mine) if mine.at > activity => iso_ms(mine.at),
            _ => iso(get(c, "last_activity_at")).unwrap_or_else(|| now_iso.clone()),
        };
        let draft = match drafts.get(&id) {
            Some(d) => d.clone(),
            None => match get(c, "suggested_reply") {
                Value::String(reply) if !reply.is_empty() && me.is_some() => {
                    json!({ "body": reply, "savedAt": iso(get(c, "suggested_at")).unwrap_or_else(|| now_iso.clone()), "suggested": true, "lastMessageId": get(c, "suggested_after") })
                }
                _ => Value::Null,
            },
        };
        let wait = waits.get(&id);
        let mut o = Map::new();
        o.insert("id".into(), json!(id));
        o.insert("contactId".into(), json!(s(c, "contact_id")));
        o.insert("channel".into(), json!(s(c, "channel")));
        o.insert(
            "channelAccountId".into(),
            opt_str(get(c, "channel_account_id")),
        );
        o.insert("replyChannel".into(), opt_str(get(c, "reply_channel")));
        o.insert("status".into(), get(c, "status").clone());
        o.insert("snoozedUntil".into(), iso_value(get(c, "snoozed_until")));
        o.insert("starred".into(), json!(truthy(c, "starred")));
        o.insert(
            "unreadCount".into(),
            json!(int(c, "unread_count") + mine.map_or(0, |x| x.unread)),
        );
        o.insert("assigneeId".into(), opt_str(get(c, "assignee_id")));
        o.insert("lastMessage".into(), last_message);
        o.insert("lastActivityAt".into(), json!(last_activity));
        o.insert(
            "openTicketId".into(),
            tickets.get(&id).map_or(Value::Null, |t| json!(t)),
        );
        o.insert(
            "waitingSince".into(),
            wait.and_then(|w| w.since)
                .map_or(Value::Null, |at| json!(iso_ms(at))),
        );
        o.insert("sla".into(), json!(sla_of(wait)));
        o.insert(
            "contactVerified".into(),
            json!(truthy(c, "contact_verified")),
        );
        o.insert(
            "alsoMatchedContactIds".into(),
            Value::Array(
                strings(get(c, "also_matched_contact_ids"))
                    .into_iter()
                    .filter(|i| seen.contains(i))
                    .map(Value::String)
                    .collect(),
            ),
        );
        o.insert("draft".into(), draft);
        o.insert(
            "createdAt".into(),
            json!(iso(get(c, "created_at")).unwrap_or_else(|| now_iso.clone())),
        );
        o.insert("deletedAt".into(), iso_value(get(c, "deleted_at")));
        out.push(Value::Object(o));
    }
    Ok(out)
}

pub async fn conversation_out(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    row: &Row,
) -> Result<Value, Error> {
    conversations_out(ctx, db, place, std::slice::from_ref(row))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::other("a conversation read back empty"))
}
