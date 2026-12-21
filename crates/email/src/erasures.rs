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

async fn scrub(db: &Db, sub: &str, account: &str, contact: &str) -> Result<Option<usize>, Error> {
    let place = [Param::from(sub), Param::from(account), Param::from(contact)];
    let recorded = rows(db, "SELECT public.contact_erasure_recorded($1, $2, $3) AS erased", &place).await?;
    if recorded.first().and_then(|r| r.bool("erased")) != Some(true) {
        return Ok(None);
    }
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('email.erasures:' || $1, 0))", &[Param::from(contact)]).await?;
    let held = rows(
        db,
        &format!(
            "SELECT m.id, m.to_addresses, m.cc_addresses, m.bcc_addresses FROM email_messages m
              WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = $3 AND NOT ({SCRUBBED}) FOR UPDATE"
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
               status_detail = CASE WHEN status IN ('queued', 'held') THEN 'Not sent: the Contact was erased.' ELSE NULL END,
               due_at = NULL, version = version + 1
             WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &owned,
        )
        .await?;
        db.query("UPDATE email_events SET url = NULL WHERE sub_account_id = $1 AND account_id = $2 AND email_id = ANY ($3::uuid[]) AND url IS NOT NULL", &owned).await?;
        let addresses = addresses_of(&held);
        if !addresses.is_empty() {
            db.query(
                "DELETE FROM email_validations WHERE sub_account_id = $1 AND account_id = $2 AND address = ANY ($3::text[])",
                &[Param::from(sub), Param::from(account), Param::array(&addresses)],
            )
            .await?;
        }
    }
    db.query(
        "UPDATE activity_log_lines SET
           before = CASE WHEN before IS NULL THEN NULL ELSE '{\"erased\": true}'::jsonb END,
           after = CASE WHEN after IS NULL THEN NULL ELSE '{\"erased\": true}'::jsonb END
         WHERE account_id = $2 AND sub_account_id = $1 AND record_kind = 'email'
           AND record_id IN (SELECT id FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3)
           AND ((before IS NOT NULL AND before <> '{\"erased\": true}'::jsonb) OR (after IS NOT NULL AND after <> '{\"erased\": true}'::jsonb))",
        &place,
    )
    .await?;
    Ok(Some(ids.len()))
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
    Ok(())
}
