// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::BusinessEventInput;
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::front::erasing::{CONVERSATIONS, Pass, may_erase};
use madops_base::json::iso_ms;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::rows as rows_of;
use madops_base::seams::search::{SourceIndex, search_index_of};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::ActionClass;
use serde_json::json;

use crate::history::{LEFT_OF_ERASED, erase_of};
use crate::tools::channels::json_map;
use crate::tools::messages::{MAIL_FILE_OWNER, erase_mail_files};

pub const WORKER: &str = "conversations.erasures";
pub const CATCH_UP: &str = "conversations.erasures.catch-up";
pub const TRASH_WORKER: &str = "conversations.trash";
const BATCH: i64 = 20;
const PURGES: i64 = 1000;

const SCRUBBED: &str = "m.body = '' AND m.subject IS NULL AND m.html IS NULL AND m.send_body IS NULL AND m.send_html IS NULL AND m.from_address IS NULL
  AND m.to_addresses = '{}' AND m.cc = '{}' AND m.bcc = '{}' AND m.deleted_at IS NOT NULL";

fn candidates(recent: bool) -> String {
    let since = if recent { "AND e.erased_at > now() - interval '2 days'" } else { "" };
    format!(
        "SELECT e.sub_account_id::text AS sub, e.account_id::text AS acct, e.contact_id::text AS contact FROM contact_erasures e
          WHERE true {since}
            AND (EXISTS (SELECT 1 FROM conversations c WHERE c.sub_account_id = e.sub_account_id AND c.account_id = e.account_id AND c.contact_id = e.contact_id
                          AND (c.deleted_at IS NULL OR c.suggested_reply IS NOT NULL
                               OR EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id AND NOT ({SCRUBBED}))
                               OR EXISTS (SELECT 1 FROM conversation_drafts d WHERE d.sub_account_id = c.sub_account_id AND d.account_id = c.account_id AND d.conversation_id = c.id AND (d.body <> '' OR d.addresses IS NOT NULL))))
              OR EXISTS (SELECT 1 FROM channel_handles h WHERE h.sub_account_id = e.sub_account_id AND h.account_id = e.account_id AND h.contact_id = e.contact_id)
              OR {LEFT_OF_ERASED})
          ORDER BY e.erased_at LIMIT {BATCH}"
    )
}

const KEPT: &str = "coalesce(m.purpose, '') IN ('informational:receipts', 'informational:consent-confirmation')";

struct Scrubbed {
    conversations: usize,
    messages: Vec<String>,
    attachments: usize,
    handles: usize,
}

async fn empty(db: &Db, sub: &str, account: &str, id: &str, ours: &str, keep: &str) -> Result<(Vec<String>, usize), Error> {
    let place = [Param::from(sub), Param::from(account), Param::from(id)];
    let theirs = format!("SELECT m.id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id IN ({ours}) AND NOT ({keep})");
    let files = format!("conversation_id IN ({ours}) AND (message_id IS NULL OR message_id IN ({theirs}))");
    let messages = rows_of(
        db,
        &format!(
            "UPDATE messages m SET from_address = NULL, to_addresses = '{{}}', cc = '{{}}', bcc = '{{}}', subject = NULL, body = '', html = NULL, send_body = NULL, send_html = NULL,
               reply_to = NULL, status_detail = NULL, status_history = '[]', social_comment = NULL, in_reply_to = NULL, variables = NULL, buttons = '[]', authentication = NULL,
               still_due = NULL, copies_not_sent = '[]', shared = NULL, reactions = '[]', edits = '[]', ai_info = NULL,
               call = CASE WHEN m.call IS NULL THEN NULL ELSE m.call || '{{\"transcript\": null, \"outcome\": null, \"notes\": null, \"transcriptNote\": null}}'::jsonb END,
               deleted_at = coalesce(m.deleted_at, now()), version = m.version + 1
             WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id IN ({ours}) AND NOT ({keep}) AND NOT ({SCRUBBED})
             RETURNING m.id"
        ),
        &place,
    )
    .await?;
    let message_ids: Vec<String> = messages.iter().map(|m| m.string("id")).collect();
    let attachments = rows_of(
        db,
        &format!(
            "UPDATE message_attachments SET file_name = 'erased', content = NULL, deleted_at = coalesce(deleted_at, now()), version = version + 1
             WHERE sub_account_id = $1 AND account_id = $2 AND {files} AND NOT (file_name = 'erased' AND content IS NULL AND deleted_at IS NOT NULL)
             RETURNING id"
        ),
        &place,
    )
    .await?;
    erase_mail_files(db, &files, &place).await?;
    db.query(
        &format!(
            "UPDATE conversation_drafts SET body = '', addresses = NULL, deleted_at = coalesce(deleted_at, now()), version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}) AND (body <> '' OR addresses IS NOT NULL OR deleted_at IS NULL)"
        ),
        &place,
    )
    .await?;
    if !message_ids.is_empty() {
        db.query(
            "UPDATE message_dispatches SET outcome = NULL, state = CASE WHEN state = 'pending' THEN 'cancelled' ELSE state END
              WHERE sub_account_id = $1 AND account_id = $2 AND message_id = ANY ($3::uuid[]) AND (outcome IS NOT NULL OR state = 'pending')",
            &[Param::from(sub), Param::from(account), Param::array(&message_ids)],
        )
        .await?;
    }
    let logged = format!(
        "{ours}
         UNION ALL {theirs}
         UNION ALL SELECT id FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND {files}
         UNION ALL SELECT id FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})"
    );
    blank_log(db, &place, "'conversation', 'message', 'comment', 'attachment', 'draft'", &logged).await?;
    blank_notices(db, &place, &format!("{ours} UNION ALL {theirs}")).await?;
    Ok((message_ids, attachments.len()))
}

async fn blank_log(db: &Db, place: &[Param], kinds: &str, ids: &str) -> Result<(), Error> {
    db.query(
        &format!(
            "UPDATE activity_log_lines SET
               before = CASE WHEN before IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END,
               after = CASE WHEN after IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END
             WHERE account_id = $2 AND sub_account_id = $1 AND record_kind IN ({kinds}) AND record_id IN ({ids})
               AND ((before IS NOT NULL AND before <> '{{\"erased\": true}}'::jsonb) OR (after IS NOT NULL AND after <> '{{\"erased\": true}}'::jsonb))"
        ),
        place,
    )
    .await?;
    Ok(())
}

async fn blank_notices(db: &Db, place: &[Param], ids: &str) -> Result<(), Error> {
    for notices in ["platform_inbox", "platform_notifications"] {
        db.query(&format!("UPDATE {notices} SET title = '', body = '' WHERE account_id = $2 AND sub_account_id = $1 AND record_id IN ({ids}) AND (title <> '' OR body <> '')"), place).await?;
    }
    Ok(())
}

async fn scrub(db: &Db, sub: &str, account: &str, contact: &str) -> Result<Option<Scrubbed>, Error> {
    let place = [Param::from(sub), Param::from(account), Param::from(contact)];
    let recorded = rows_of(db, "SELECT public.contact_erasure_recorded($1, $2, $3) AS erased", &place).await?;
    if recorded.first().and_then(|r| r.bool("erased")) != Some(true) {
        return Ok(None);
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('conversations.erasures:' || $1, 0))", &[Param::from(contact)]).await?;
    let ours = "SELECT id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3";
    let (mut messages, attachments) = empty(db, sub, account, contact, ours, "FALSE").await?;
    messages.extend(erase_of(db, &place).await?);
    db.query(&format!("UPDATE tickets SET subject = '' WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}) AND subject <> ''"), &place).await?;
    blank_log(db, &place, "'ticket'", &format!("SELECT id FROM tickets WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})")).await?;
    blank_notices(db, &place, &format!("SELECT id FROM tickets WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})")).await?;
    let conversations = db
        .execute(
            "UPDATE conversations SET suggested_reply = NULL, suggested_after = NULL, deleted_at = coalesce(deleted_at, now()), version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND (deleted_at IS NULL OR suggested_reply IS NOT NULL)",
            &place,
        )
        .await?;
    db.query(
        "WITH theirs AS (
           UPDATE live_chat_visitors v SET name = NULL, email = NULL, phone = NULL FROM channel_handles h
            WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.contact_id = $3
              AND v.sub_account_id = h.sub_account_id AND v.account_id = h.account_id AND v.channel_account_id = h.channel_account_id AND v.handle = h.handle
           RETURNING v.id)
         DELETE FROM live_chat_uploads u USING theirs WHERE u.sub_account_id = $1 AND u.account_id = $2 AND u.visitor_id = theirs.id",
        &place,
    )
    .await?;
    let handles = rows_of(db, "DELETE FROM channel_handles WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 RETURNING handle", &place).await?;
    if !handles.is_empty() {
        let gone: Vec<String> = handles.iter().filter_map(|h| h.str("handle")).collect();
        db.query(
            "UPDATE channel_handles SET replaces = NULL WHERE sub_account_id = $1 AND account_id = $2 AND replaces = ANY ($3::text[])",
            &[Param::from(sub), Param::from(account), Param::array(&gone)],
        )
        .await?;
    }
    Ok(Some(Scrubbed { conversations: conversations as usize, messages, attachments, handles: handles.len() }))
}

async fn log(db: &Db, sub: &str, account: &str, worker: &str, event: BusinessEventInput, reason: &str) -> Result<(), Error> {
    let tenant = TenantContext::new(account, Some(sub.to_owned()), Principal::new(PrincipalKind::System, worker), 1);
    let action = ActionInput {
        action: event.type_.clone(),
        action_class: Some(ActionClass::Irreversible),
        lines: Vec::new(),
        events: vec![event],
        reason: Some(reason.into()),
        entry_id: None,
        undo_of: None,
        needs: Vec::new(),
    };
    append_action(db, &tenant, &action, &AppendOptions { tenant_entered: false, continues: None }).await?;
    Ok(())
}

fn report(platform: &Platform, message: &str) {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        madops_base::front::harness::unexpected(message, WORKER);
        return;
    }
    let _ = platform;
    madops_base::front::log::report_error(WORKER, message);
}

pub async fn pass(platform: &Platform, recent: bool) -> Result<(), Error> {
    let due = platform.database.system(|db: Db| async move { rows_of(&db, &candidates(recent), &[]).await }).await?;
    for found in due {
        let (sub, account, contact) = (found.string("sub"), found.string("acct"), found.string("contact"));
        let done = platform
            .database
            .system(|db: Db| {
                let (sub, account, contact) = (sub.clone(), account.clone(), contact.clone());
                async move {
                    let Some(done) = scrub(&db, &sub, &account, &contact).await? else { return Ok(None) };
                    let changed = done.conversations + done.messages.len() + done.attachments + done.handles > 0;
                    if changed {
                        let data = json!({ "contactId": contact, "conversations": done.conversations, "messages": done.messages.len(), "attachments": done.attachments, "handles": done.handles });
                        let event = BusinessEventInput::new("conversations.erasure.scrubbed", json_map(data));
                        log(&db, &sub, &account, WORKER, event, "An erased Contact's conversations, messages, attachments and addresses were erased").await?;
                    }
                    Ok(Some(done))
                }
            })
            .await;
        let unindexed = match (done, search_index_of(&platform.seams)) {
            (Ok(Some(done)), Some(index)) => index.delete_documents(SourceIndex::Messages, &done.messages).await,
            (Err(error), _) => Err(error),
            _ => Ok(()),
        };
        if let Err(error) = unindexed {
            report(platform, &format!("erasing Contact {contact}'s conversations in Sub-account {sub}: {error}"));
        }
    }
    Ok(())
}

const DUE: &str = "c.purged_at IS NULL AND c.deleted_at <= $1::timestamptz - tenancy.trash_time()";

pub async fn purge_trash(platform: Platform, pass: Pass) -> Result<(), Error> {
    let now = iso_ms(platform.now());
    let counting = format!(
        "WITH due AS (SELECT c.* FROM conversations c WHERE {DUE}),
              said AS (SELECT m.*, {KEPT} AS kept FROM due c JOIN messages m ON m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id),
              files AS (SELECT a.size_bytes, a.content IS NOT NULL OR o.id IS NOT NULL AS here, r.id IS NOT NULL AS filed FROM due c
                          JOIN message_attachments a ON a.sub_account_id = c.sub_account_id AND a.account_id = c.account_id AND a.conversation_id = c.id
                          LEFT JOIN said m ON m.sub_account_id = a.sub_account_id AND m.account_id = a.account_id AND m.id = a.message_id
                          LEFT JOIN owned_files o ON o.sub_account_id = a.sub_account_id AND o.account_id = a.account_id AND o.id = a.file_id AND o.owner_kind = '{MAIL_FILE_OWNER}' AND o.deleted_at IS NULL
                          LEFT JOIN record_files r ON r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.file_id AND r.deleted_at IS NULL
                         WHERE m.kept IS NOT TRUE)
         SELECT (SELECT count(*) FROM due)::bigint AS conversations, (SELECT min(deleted_at)::date::text FROM due) AS oldest,
                (SELECT count(*) FROM said WHERE NOT kept)::bigint AS messages, (SELECT count(*) FROM said WHERE kept)::bigint AS kept,
                count(*) FILTER (WHERE here)::bigint AS files, coalesce(sum(size_bytes) FILTER (WHERE here), 0)::bigint AS bytes, count(*) FILTER (WHERE filed)::bigint AS filed FROM files"
    );
    let db = Database::borrow(&platform.database.migrator).await?;
    let sums = db.query(&counting, &[Param::from(now.as_str())]).await?;
    let sum = |column: &str| sums.first().and_then(|row| row.i64(column)).unwrap_or(0);
    let line = json!({
        "conversations": sum("conversations"), "messages": sum("messages"), "files": sum("files"), "megabytes": (sum("bytes") as f64 / 100_000.0).round() / 10.0,
        "oldest": sums.first().and_then(|row| row.str("oldest")), "keptMessages": sum("kept"), "filesOnTheContact": sum("filed"),
    });
    if !may_erase(pass, CONVERSATIONS, line) {
        return Ok(());
    }
    let due = db.query(&format!("SELECT c.sub_account_id, c.account_id, c.id FROM conversations c WHERE {DUE} ORDER BY c.deleted_at LIMIT {PURGES}"), &[Param::from(now.as_str())]).await?;
    drop(db);
    for found in due {
        let [sub, account, id] = ["sub_account_id", "account_id", "id"].map(|column| found.string(column));
        let done = platform
            .database
            .system(|db: Db| {
                let (sub, account, id, now) = (sub.clone(), account.clone(), id.clone(), now.clone());
                async move {
                    let place = [Param::from(now), Param::from(sub.as_str()), Param::from(account.as_str()), Param::from(id.as_str())];
                    let gone = format!(
                        "UPDATE conversations c SET purged_at = now(), suggested_reply = NULL, suggested_after = NULL, version = c.version + 1
                          WHERE {DUE} AND c.sub_account_id = $2 AND c.account_id = $3 AND c.id = $4"
                    );
                    if db.execute(&gone, &place).await? == 0 {
                        return Ok(Vec::new());
                    }
                    let (messages, attachments) = empty(&db, &sub, &account, &id, "SELECT $3::uuid", KEPT).await?;
                    let mut event = BusinessEventInput::new("conversations.trash.purged", json_map(json!({ "messages": messages.len(), "attachments": attachments })));
                    (event.record_kind, event.record_id) = (Some("conversation".into()), Some(id.clone()));
                    log(&db, &sub, &account, TRASH_WORKER, event, "A conversation's time in the trash was over, so its messages and files were erased").await?;
                    Ok(messages)
                }
            })
            .await;
        let unindexed = match (done, search_index_of(&platform.seams)) {
            (Ok(messages), Some(index)) if !messages.is_empty() => index.delete_documents(SourceIndex::Messages, &messages).await,
            (Err(error), _) => Err(error),
            _ => Ok(()),
        };
        if let Err(error) = unindexed {
            report(&platform, &format!("erasing the trashed conversation {id} in Sub-account {sub}: {error}"));
        }
    }
    Ok(())
}
