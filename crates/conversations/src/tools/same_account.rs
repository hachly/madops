// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{Place, db_of, place_of, record_tool};
use madops_base::runtime::CallOptions;
use madops_base::secrets::secrets;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::fold::{fold_into, hand_over};
use crate::objects::{CHANNEL_ACCOUNT, change_object};
use crate::store::{MODULE, live_conversation_of, lock_conversations};
use crate::tools::channels::{PHONE_CHANNELS, cut_off_key, json_map, reconnected};
use crate::util::{Row, get, id_of, ms, one_of, p, rows_of, s, text};

pub const MERGE_TOOL: &str = "channel-accounts.duplicates.merge";
const SOURCE: &str = "conversations.same-account";

fn one_account(channel: &str) -> bool {
    !PHONE_CHANNELS.contains(&channel)
}

pub async fn lock_same(db: &Db, place: &Place, channel: &str, external_id: &str) -> Result<Vec<Row>, Error> {
    db.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('conversations.channel-account:' || $1 || ':' || $2 || ':' || $3, 0))",
        &[p(place.sub_account_id.as_str()), p(channel), p(external_id)],
    )
    .await?;
    rows_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = $3 AND external_id = $4 AND deleted_at IS NULL ORDER BY created_at, id FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(channel), p(external_id)],
    )
    .await
}

pub async fn merged_into(db: &Db, place: &Place, row: &Row, lock: bool) -> Result<Option<Row>, Error> {
    let channel = s(row, "channel");
    let Some(external_id) = text(row, "external_id").filter(|_| one_account(&channel)) else {
        return Ok(None);
    };
    let sql = format!(
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND channel = $3 AND external_id = $4 AND deleted_at IS NULL ORDER BY created_at, id LIMIT 1{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    one_of(db, &sql, &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(channel), p(external_id)]).await
}

async fn move_to(db: &Db, place: &Place, from: &str, to: &str) -> Result<(u64, u64), Error> {
    let params = [p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(from), p(to)];
    let conversations = db
        .execute(
            "UPDATE conversations SET channel_account_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3",
            &params,
        )
        .await?;
    let messages = db
        .execute(
            "UPDATE messages m SET channel_account_id = $4 WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.channel_account_id = $3
               AND (m.external_id IS NULL OR NOT EXISTS (SELECT 1 FROM messages x WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.channel_account_id = $4 AND x.external_id = m.external_id))",
            &params,
        )
        .await?;
    db.execute(
        "UPDATE channel_handles h SET channel_account_id = $4 WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.channel_account_id = $3
           AND NOT EXISTS (SELECT 1 FROM channel_handles x WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.channel_account_id = $4 AND x.handle = h.handle)",
        &params,
    )
    .await?;
    db.execute(
        "UPDATE whatsapp_templates t SET channel_account_id = $4 WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.channel_account_id = $3
           AND (t.deleted_at IS NOT NULL OR NOT EXISTS (SELECT 1 FROM whatsapp_templates x WHERE x.sub_account_id = $1 AND x.account_id = $2 AND x.channel_account_id = $4
                                                        AND x.name = t.name AND x.language = t.language AND x.deleted_at IS NULL))",
        &params,
    )
    .await?;
    Ok((conversations, messages))
}

async fn fold_same_people(ctx: &Ctx, db: &Db, place: &Place, copy_id: &str, keep_id: &str, now: i64) -> Result<(), Error> {
    let pairs = rows_of(
        db,
        "SELECT DISTINCT c.id, k.contact_id AS into_contact FROM channel_handles o
           JOIN channel_handles k ON k.sub_account_id = o.sub_account_id AND k.account_id = o.account_id AND k.channel_account_id = $4 AND k.handle = o.handle AND k.contact_id <> o.contact_id
           JOIN records r ON r.sub_account_id = k.sub_account_id AND r.account_id = k.account_id AND r.id = k.contact_id AND r.deleted_at IS NULL
           JOIN conversations c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.contact_id = o.contact_id AND c.post_id IS NULL AND c.deleted_at IS NULL
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.channel_account_id = $3
            AND EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id
                          AND m.direction = 'inbound' AND m.from_address = o.handle AND m.channel_account_id IN ($3, $4))
          ORDER BY c.id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(copy_id), p(keep_id)],
    )
    .await?;
    for pair in &pairs {
        let into_contact = s(pair, "into_contact");
        db.query("SELECT pg_advisory_xact_lock(hashtextextended('conversations.contact:' || $1, 0))", &[p(into_contact.as_str())]).await?;
        let into = live_conversation_of(db, place, &into_contact, false).await?;
        let mut ids = vec![id_of(pair)];
        ids.extend(into.iter().map(id_of));
        let locked = lock_conversations(db, place, &ids).await?;
        let Some(from) = locked.iter().find(|r| id_of(r) == id_of(pair) && get(r, "deleted_at").is_null()) else { continue };
        match into.and_then(|i| locked.iter().find(|r| id_of(r) == id_of(&i)).cloned()) {
            Some(into) => {
                fold_into(ctx, db, place, from, &into, now).await?;
            }
            None => {
                hand_over(ctx, db, place, from, &into_contact).await?;
            }
        }
    }
    Ok(())
}

pub async fn merge_rows(ctx: &Ctx, db: &Db, place: &Place, rows: Vec<Row>, now: i64) -> Result<Row, Error> {
    let mut rows = rows.into_iter();
    let Some(keep) = rows.next() else {
        return Err(Error::other("no Channel account to keep"));
    };
    let others: Vec<Row> = rows.collect();
    if others.is_empty() {
        return Ok(keep);
    }
    let keep_id = id_of(&keep);
    let live = std::iter::once(&keep)
        .chain(others.iter())
        .filter(|r| s(r, "status") != "disconnected")
        .max_by_key(|r| (s(r, "status") == "healthy", ms(r, "created_at").unwrap_or(0), id_of(r)))
        .filter(|l| id_of(l) != keep_id)
        .cloned();
    let sub = p(place.sub_account_id.as_str());
    let account = p(place.account_id.as_str());
    let mut kept_row = keep.clone();
    let moved_key = live.as_ref().and_then(|l| text(l, "key_secret_id"));
    if let Some(live) = &live {
        let mut set = Map::new();
        for column in ["status", "status_reason", "name", "address", "abilities", "quality", "standing", "disconnected_at"] {
            set.insert(column.to_owned(), get(live, column).clone());
        }
        change_object(ctx, db, place, &CHANNEL_ACCOUNT, &keep, &set).await?;
        kept_row = one_of(
            db,
            "UPDATE channel_accounts k SET key_secret_id = l.key_secret_id, display_name = l.display_name, business_app = l.business_app, own_account = l.own_account,
               webhook_fields = l.webhook_fields, waiting_reason = l.waiting_reason, waiting_until = l.waiting_until, refused_send_at = NULL, connected_at = l.connected_at
             FROM channel_accounts l
             WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.id = $3 AND l.sub_account_id = $1 AND l.account_id = $2 AND l.id = $4 RETURNING k.*",
            &[sub.clone(), account.clone(), p(keep_id.as_str()), p(id_of(live))],
        )
        .await?
        .ok_or_else(|| Error::other("the kept Channel account is gone"))?;
        if let Some(old) = text(&keep, "key_secret_id").filter(|old| Some(old) != moved_key.as_ref()) {
            secrets::delete(db, &old).await?;
        }
    }
    for other in &others {
        let other_id = id_of(other);
        let (conversations, messages) = move_to(db, place, &other_id, &keep_id).await?;
        fold_same_people(ctx, db, place, &other_id, &keep_id, now).await?;
        db.execute(
            "UPDATE channel_accounts SET key_secret_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[sub.clone(), account.clone(), p(other_id.as_str())],
        )
        .await?;
        if let Some(stale) = text(other, "key_secret_id").filter(|k| Some(k) != moved_key.as_ref()) {
            secrets::delete(db, &stale).await?;
        }
        let mut set = Map::new();
        set.insert("deleted_at".into(), Value::String(iso_ms(now)));
        change_object(ctx, db, place, &CHANNEL_ACCOUNT, other, &set).await?;
        ctx.activity.event(BusinessEventInput {
            record_kind: Some(CHANNEL_ACCOUNT.kind.to_owned()),
            record_id: Some(other_id.clone()),
            ..BusinessEventInput::new(
                "channel-accounts.merged",
                json_map(json!({ "channelAccountId": keep_id, "mergedId": other_id, "conversations": conversations, "messages": messages, "attentionResolved": cut_off_key(&other_id) })),
            )
        });
    }
    if s(&keep, "status") != "healthy" && s(&kept_row, "status") == "healthy" {
        reconnected(ctx, &kept_row);
    }
    Ok(kept_row)
}

async fn merge_here(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let groups = rows_of(
        db,
        "SELECT channel, external_id FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND external_id IS NOT NULL
           AND channel NOT IN ('sms', 'mms', 'call') GROUP BY channel, external_id HAVING count(*) > 1 ORDER BY channel, external_id",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let mut merged = 0;
    for group in &groups {
        let (channel, external_id) = (s(group, "channel"), s(group, "external_id"));
        let rows = lock_same(db, &place, &channel, &external_id).await?;
        if rows.len() < 2 {
            continue;
        }
        merged += rows.len() - 1;
        merge_rows(&ctx, db, &place, rows, deps.now()).await?;
    }
    let out = json!({ "merged": merged });
    Ok(if merged == 0 { kept(&ctx, out) } else { out })
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: MERGE_TOOL,
        title: "Merge the copies of one Channel account",
        description: "For the platform's start-up job only: where this Sub-account holds more than one Channel account for the same account at its provider (the same Channel and the provider's id), they become one. The oldest stays, with the newest live one's connection and health; the others' conversations, messages, handles and templates move to it, and they go to the trash; a person the copies knew as two Contacts keeps one conversation, the kept account's Contact's, holding both, so a reference to one of them finds the one that stays. merged counts the copies taken away.",
        input: z::object([]),
        output: z::object([("merged", z::number().int().nonnegative())]),
        tables: vec![
            "channel_accounts",
            "conversations",
            "messages",
            "message_attachments",
            "tickets",
            "conversation_drafts",
            "channel_handles",
            "whatsapp_templates",
        ],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The copies were one account at the provider; connecting it again keeps it one."),
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({})],
        handler: handler(merge_here),
        ..Tool::default()
    })]
}

static PASSED: AtomicBool = AtomicBool::new(false);

pub async fn merge_once(platform: Platform) -> Result<(), Error> {
    if PASSED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    if let Err(error) = merge_pass(&platform).await {
        report_error(SOURCE, &error.to_string());
    }
    Ok(())
}

async fn merge_pass(platform: &Platform) -> Result<(), Error> {
    let places = platform
        .database
        .system(|db| async move {
            rows_of(
                &db,
                "SELECT DISTINCT d.account_id, d.sub_account_id FROM (
                   SELECT account_id, sub_account_id FROM channel_accounts WHERE deleted_at IS NULL AND external_id IS NOT NULL AND channel NOT IN ('sms', 'mms', 'call')
                   GROUP BY account_id, sub_account_id, channel, external_id HAVING count(*) > 1) d",
                &[],
            )
            .await
        })
        .await?;
    for place in places {
        let (account_id, sub_account_id) = (s(&place, "account_id"), s(&place, "sub_account_id"));
        let tenant = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, SOURCE), 1);
        let mut call = CallOptions::new(tenant, Surface::Workflow);
        call.operation_id = Some(json!(format!("{SOURCE}-{}", new_id())));
        if let Err(error) = platform.runtime().run(MERGE_TOOL, json!({}), call).await.into_result() {
            report_error(SOURCE, &format!("{MERGE_TOOL} in {sub_account_id}: {}: {}", error.code.as_str(), error.message));
        }
    }
    Ok(())
}
