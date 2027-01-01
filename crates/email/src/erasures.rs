// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::BusinessEventInput;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::rows;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::ActionClass;
use serde_json::{Map, Value, json};

pub const WORKER: &str = "email.erasures";
pub const CATCH_UP: &str = "email.erasures.catch-up";
const BATCH: i64 = 20;

const SCRUBBED: &str = "m.to_addresses = '{}' AND m.cc_addresses = '{}' AND m.bcc_addresses = '{}' AND m.subject = ''
  AND m.html IS NULL AND m.text IS NULL AND m.send_html IS NULL AND m.send_text IS NULL";

fn candidates(recent: bool) -> String {
    let since = if recent { "AND e.erased_at > now() - interval '2 days'" } else { "" };
    format!(
        "SELECT e.sub_account_id::text AS sub, e.account_id::text AS acct, e.contact_id::text AS contact FROM contact_erasures e
          WHERE true {since}
            AND EXISTS (SELECT 1 FROM email_messages m WHERE m.sub_account_id = e.sub_account_id AND m.contact_id = e.contact_id AND m.account_id = e.account_id AND NOT ({SCRUBBED}))
          ORDER BY e.erased_at LIMIT {BATCH}"
    )
}

fn addresses_of(found: &[madops_base::db::Row]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in found {
        for column in ["to_addresses", "cc_addresses", "bcc_addresses"] {
            for address in row.value(column).as_array().into_iter().flatten().filter_map(Value::as_str) {
                let address = address.trim().to_lowercase();
                if !address.is_empty() && !out.contains(&address) {
                    out.push(address);
                }
            }
        }
    }
    out
}

const OF_CONVERSATION: &str = "m.contact_id = (SELECT c.contact_id FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND c.purged_at IS NOT NULL)
  AND m.message_id IN (SELECT t.id FROM messages t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3 AND t.body = '' AND t.to_addresses = '{}' AND t.deleted_at IS NOT NULL)";

async fn scrub(db: &Db, sub: &str, account: &str, contact: &str) -> Result<Option<usize>, Error> {
    let recorded = rows(db, "SELECT public.contact_erasure_recorded($1, $2, $3) AS erased", &[Param::from(sub), Param::from(account), Param::from(contact)]).await?;
    if recorded.first().and_then(|r| r.bool("erased")) != Some(true) {
        return Ok(None);
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('email.erasures:' || $1, 0))", &[Param::from(contact)]).await?;
    let (emails, addresses) = empty(db, sub, account, contact, "m.contact_id = $3", "Not sent: the Contact was erased.").await?;
    if !addresses.is_empty() {
        let theirs = [Param::from(sub), Param::from(account), Param::array(&addresses)];
        db.query("DELETE FROM email_validations WHERE sub_account_id = $1 AND account_id = $2 AND address = ANY ($3::text[])", &theirs).await?;
        db.query("DELETE FROM email_mailbox_mail WHERE sub_account_id = $1 AND account_id = $2 AND left_out = ANY ($3::text[])", &theirs).await?;
    }
    Ok(Some(emails))
}

async fn empty(db: &Db, sub: &str, account: &str, id: &str, these: &str, unsent: &str) -> Result<(usize, Vec<String>), Error> {
    let place = [Param::from(sub), Param::from(account), Param::from(id)];
    let held = rows(
        db,
        &format!(
            "SELECT m.id, m.to_addresses, m.cc_addresses, m.bcc_addresses FROM email_messages m
              WHERE m.sub_account_id = $1 AND m.account_id = $2 AND {these} AND NOT ({SCRUBBED}) FOR UPDATE"
        ),
        &place,
    )
    .await?;
    let ids: Vec<String> = held.iter().map(|m| m.string("id")).collect();
    if !ids.is_empty() {
        let owned = [Param::from(sub), Param::from(account), Param::array(&ids)];
        db.query(
            "UPDATE email_messages SET to_addresses = '{}', cc_addresses = '{}', bcc_addresses = '{}', subject = '', html = NULL, text = NULL, send_html = NULL, send_text = NULL,
               attachments = '[]', headers = '{}', bounce = NULL, validation = NULL, reply_thread = NULL, still_due = NULL, copies_not_sent = '[]',
               status = CASE WHEN status IN ('queued', 'held') THEN 'failed' ELSE status END,
               status_detail = CASE WHEN status IN ('queued', 'held') THEN $4::text ELSE NULL END,
               due_at = NULL, version = version + 1
             WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[owned.as_slice(), &[Param::from(unsent)]].concat(),
        )
        .await?;
        db.query("UPDATE email_events SET url = NULL WHERE sub_account_id = $1 AND account_id = $2 AND email_id = ANY ($3::uuid[]) AND url IS NOT NULL", &owned).await?;
    }
    db.query(
        &format!(
            "UPDATE activity_log_lines SET
               before = CASE WHEN before IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END,
               after = CASE WHEN after IS NULL THEN NULL ELSE '{{\"erased\": true}}'::jsonb END
             WHERE account_id = $2 AND sub_account_id = $1 AND record_kind = 'email'
               AND record_id IN (SELECT m.id FROM email_messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND {these})
               AND ((before IS NOT NULL AND before <> '{{\"erased\": true}}'::jsonb) OR (after IS NOT NULL AND after <> '{{\"erased\": true}}'::jsonb))"
        ),
        &place,
    )
    .await?;
    Ok((ids.len(), addresses_of(&held)))
}

async fn empty_purged(platform: &Platform) -> Result<(), Error> {
    let due = platform
        .database
        .system(|db: Db| async move {
            rows(
                &db,
                &format!(
                    "SELECT c.sub_account_id::text AS sub, c.account_id::text AS acct, c.id::text AS conversation FROM conversations c
                      WHERE c.purged_at > now() - interval '7 days' AND EXISTS (
                        SELECT 1 FROM messages t JOIN email_messages m ON m.sub_account_id = t.sub_account_id AND m.account_id = t.account_id AND m.contact_id = c.contact_id AND m.message_id = t.id
                         WHERE t.sub_account_id = c.sub_account_id AND t.account_id = c.account_id AND t.conversation_id = c.id AND t.channel = 'email'
                           AND t.body = '' AND t.to_addresses = '{{}}' AND t.deleted_at IS NOT NULL AND NOT ({SCRUBBED}))
                      ORDER BY c.purged_at LIMIT 1000"
                ),
                &[],
            )
            .await
        })
        .await?;
    for found in due {
        let [sub, account, conversation] = ["sub", "acct", "conversation"].map(|column| found.string(column));
        let (id, place) = (conversation.clone(), sub.clone());
        let done = platform.database.system(|db: Db| async move { empty(&db, &sub, &account, &conversation, OF_CONVERSATION, "Not sent: its conversation was deleted.").await }).await;
        if let Err(error) = done {
            report(platform, &format!("erasing the emails of the purged conversation {id} in Sub-account {place}: {error}"));
        }
    }
    Ok(())
}

async fn log(db: &Db, sub: &str, account: &str, contact: &str, emails: usize) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("contactId".into(), json!(contact));
    data.insert("emails".into(), json!(emails));
    let tenant = TenantContext::new(account, Some(sub.to_owned()), Principal::new(PrincipalKind::System, WORKER), 1);
    let action = ActionInput {
        action: "email.erasure.scrubbed".into(),
        action_class: Some(ActionClass::Irreversible),
        lines: Vec::new(),
        events: vec![BusinessEventInput::new("email.erasure.scrubbed", data)],
        reason: Some("An erased Contact's emails were erased: addresses, subjects, bodies and attachments".into()),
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
    let due = platform.database.system(|db: Db| async move { rows(&db, &candidates(recent), &[]).await }).await?;
    for found in due {
        let (sub, account, contact) = (found.string("sub"), found.string("acct"), found.string("contact"));
        let (who, place) = (contact.clone(), sub.clone());
        let done = platform
            .database
            .system(|db: Db| async move {
                if let Some(emails) = scrub(&db, &sub, &account, &contact).await?
                    && emails > 0
                {
                    log(&db, &sub, &account, &contact, emails).await?;
                }
                Ok(())
            })
            .await;
        if let Err(error) = done {
            report(platform, &format!("erasing Contact {who}'s emails in Sub-account {place}: {error}"));
        }
    }
    if recent { Ok(()) } else { empty_purged(platform).await }
}
