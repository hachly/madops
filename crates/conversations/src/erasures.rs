// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::BusinessEventInput;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::rows as rows_of;
use madops_base::seams::search::{IndexName, delete_documents, search_index_of};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::ActionClass;
use serde_json::{Map, json};

pub const WORKER: &str = "conversations.erasures";
pub const CATCH_UP: &str = "conversations.erasures.catch-up";
const BATCH: i64 = 20;

const SCRUBBED: &str = "m.body = '' AND m.subject IS NULL AND m.html IS NULL AND m.send_body IS NULL AND m.send_html IS NULL AND m.from_address IS NULL
  AND m.to_addresses = '{}' AND m.cc = '{}' AND m.bcc = '{}' AND m.deleted_at IS NOT NULL";

const KINDS: &str = "'conversation', 'message', 'comment', 'attachment', 'draft', 'ticket'";

fn candidates(recent: bool) -> String {
    let since = if recent { "AND e.erased_at > now() - interval '2 days'" } else { "" };
    format!(
        "SELECT e.sub_account_id::text AS sub, e.account_id::text AS acct, e.contact_id::text AS contact FROM contact_erasures e
          WHERE true {since}
            AND (EXISTS (SELECT 1 FROM conversations c WHERE c.sub_account_id = e.sub_account_id AND c.account_id = e.account_id AND c.contact_id = e.contact_id
                          AND (c.deleted_at IS NULL OR c.suggested_reply IS NOT NULL
                               OR EXISTS (SELECT 1 FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id AND NOT ({SCRUBBED}))))
              OR EXISTS (SELECT 1 FROM channel_handles h WHERE h.sub_account_id = e.sub_account_id AND h.account_id = e.account_id AND h.contact_id = e.contact_id))
          ORDER BY e.erased_at LIMIT {BATCH}"
    )
}

struct Scrubbed {
    conversations: usize,
    messages: Vec<String>,
    attachments: usize,
    handles: usize,
}

async fn scrub(db: &Db, sub: &str, account: &str, contact: &str) -> Result<Option<Scrubbed>, Error> {
    let place = [Param::from(sub), Param::from(account), Param::from(contact)];
    let recorded = rows_of(db, "SELECT public.contact_erasure_recorded($1, $2, $3) AS erased", &place).await?;
    if recorded.first().and_then(|r| r.bool("erased")) != Some(true) {
        return Ok(None);
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('conversations.erasures:' || $1, 0))", &[Param::from(contact)]).await?;
    let ours = "SELECT id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3";
    let messages = rows_of(
        db,
        &format!(
            "UPDATE messages m SET from_address = NULL, to_addresses = '{{}}', cc = '{{}}', bcc = '{{}}', subject = NULL, body = '', html = NULL, send_body = NULL, send_html = NULL,
               reply_to = NULL, status_detail = NULL, status_history = '[]', social_comment = NULL, in_reply_to = NULL, variables = NULL, buttons = '[]', authentication = NULL,
               still_due = NULL, copies_not_sent = '[]', shared = NULL, reactions = '[]', edits = '[]', ai_info = NULL,
               call = CASE WHEN m.call IS NULL THEN NULL ELSE m.call || '{{\"transcript\": null, \"outcome\": null, \"transcriptNote\": null}}'::jsonb END,
               deleted_at = coalesce(m.deleted_at, now()), version = m.version + 1
             WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id IN ({ours}) AND NOT ({SCRUBBED})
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
             WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}) AND NOT (file_name = 'erased' AND content IS NULL AND deleted_at IS NOT NULL)
             RETURNING id"
        ),
        &place,
    )
    .await?;
    db.query(
        &format!(
            "UPDATE conversation_drafts SET body = '', deleted_at = coalesce(deleted_at, now()), version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}) AND (body <> '' OR deleted_at IS NULL)"
        ),
        &place,
    )
    .await?;
    db.query(&format!("UPDATE tickets SET subject = '' WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}) AND subject <> ''"), &place).await?;
    if !message_ids.is_empty() {
        db.query(
            "UPDATE message_dispatches SET outcome = NULL, state = CASE WHEN state = 'pending' THEN 'cancelled' ELSE state END
              WHERE sub_account_id = $1 AND account_id = $2 AND message_id = ANY ($3::uuid[]) AND (outcome IS NOT NULL OR state = 'pending')",
            &[Param::from(sub), Param::from(account), Param::array(&message_ids)],
        )
        .await?;
    }
    db.query(
        &format!(
            "UPDATE activity_log_lines SET
               before = CASE WHEN before IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END,
               after = CASE WHEN after IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END
             WHERE account_id = $2 AND sub_account_id = $1 AND record_kind IN ({KINDS})
               AND record_id IN (
                 {ours}
                 UNION ALL SELECT id FROM messages WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})
                 UNION ALL SELECT id FROM message_attachments WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})
                 UNION ALL SELECT id FROM conversation_drafts WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours})
                 UNION ALL SELECT id FROM tickets WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN ({ours}))
               AND ((before IS NOT NULL AND before <> '{{\"erased\": true}}'::jsonb) OR (after IS NOT NULL AND after <> '{{\"erased\": true}}'::jsonb))"
        ),
        &place,
    )
    .await?;
    db.query(
        &format!("UPDATE platform_inbox SET body = '' WHERE account_id = $2 AND sub_account_id = $1 AND record_id IN ({ours}) AND body <> ''"),
        &place,
    )
    .await?;
    let conversations = db
        .execute(
            "UPDATE conversations SET suggested_reply = NULL, deleted_at = coalesce(deleted_at, now()), version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND (deleted_at IS NULL OR suggested_reply IS NOT NULL)",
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
    Ok(Some(Scrubbed { conversations: conversations as usize, messages: message_ids, attachments: attachments.len(), handles: handles.len() }))
}

async fn log(db: &Db, sub: &str, account: &str, contact: &str, done: &Scrubbed) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("contactId".into(), json!(contact));
    data.insert("conversations".into(), json!(done.conversations));
    data.insert("messages".into(), json!(done.messages.len()));
    data.insert("attachments".into(), json!(done.attachments));
    data.insert("handles".into(), json!(done.handles));
    let tenant = TenantContext::new(account, Some(sub.to_owned()), Principal::new(PrincipalKind::System, WORKER), 1);
    let action = ActionInput {
        action: "conversations.erasure.scrubbed".into(),
        action_class: Some(ActionClass::Irreversible),
        lines: Vec::new(),
        events: vec![BusinessEventInput::new("conversations.erasure.scrubbed", data)],
        reason: Some("An erased Contact's conversations, messages, attachments and addresses were erased".into()),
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
                        log(&db, &sub, &account, &contact, &done).await?;
                    }
                    Ok(Some(done))
                }
            })
            .await;
        let unindexed = match (done, search_index_of(&platform.seams)) {
            (Ok(Some(done)), Some(index)) => delete_documents(index.as_ref(), IndexName::Messages, &done.messages).await,
            (Err(error), _) => Err(error),
            _ => Ok(()),
        };
        if let Err(error) = unindexed {
            report(platform, &format!("erasing Contact {contact}'s conversations in Sub-account {sub}: {error}"));
        }
    }
    Ok(())
}
