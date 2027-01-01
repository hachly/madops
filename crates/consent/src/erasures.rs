// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::db::{Database, Param};
use madops_base::error::Error;
use madops_base::kit::outbox::{EventRef, apply_once};
use madops_base::record::text;
use regex::Regex;
use serde_json::json;

const CONSUMER: &str = "consent.erasures";

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap_or_else(|_| unreachable!()));

pub async fn follow(database: &Database) -> Result<(), Error> {
    let pool = &database.migrator;
    let events = Database::borrow(pool)
        .await?
        .query(
            "SELECT e.event_id, e.account_id, e.sub_account_id, e.data->>'contactId' AS contact_id FROM outbox_events e
         WHERE e.kind = 'business' AND e.event_type = 'contacts.erased' AND e.created_at > now() - interval '7 days'
           AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = $1 AND r.event_id = e.event_id)
         ORDER BY e.created_at LIMIT 50",
            &[text(CONSUMER)],
        )
        .await?;
    let mut done = Ok(());
    for event in events {
        let event_id = event.string("event_id");
        let account_id = event.string("account_id");
        let sub_account_id = event.str("sub_account_id");
        let contact_id = event.str("contact_id");
        let reference = EventRef { event_id: event_id.clone(), account_id: account_id.clone(), sub_account_id: sub_account_id.clone() };
        let applied = apply_once(pool, CONSUMER, &reference, |tx| async move {
            let now_in = tx.query_opt("SELECT s.account_id FROM sub_accounts s WHERE s.id = $1 FOR KEY SHARE", &[Param::from(sub_account_id.as_deref())]).await?;
            let account_id = now_in.map_or(account_id, |s| s.string("account_id"));
            let erased = match (&contact_id, &sub_account_id) {
                (Some(contact), Some(sub)) if UUID.is_match(contact) => tx
                    .query("SELECT public.contact_erasure_recorded($1, $2, $3) AS erased", &[text(sub), text(&account_id), text(contact)])
                    .await?
                    .first()
                    .and_then(|r| r.bool("erased"))
                    == Some(true),
                _ => false,
            };
            if !erased {
                eprintln!(
                    "{}",
                    madops_base::json::stringify(&json!({
                        "message": "consent.erasures: contacts.erased names no erased Contact; nothing blanked",
                        "eventId": event_id,
                        "accountId": account_id,
                        "subAccountId": sub_account_id,
                        "contactId": contact_id,
                    }))
                );
                return Ok(());
            }
            let accounts = "ARRAY(SELECT $1::uuid UNION SELECT from_account_id FROM handovers UNION SELECT to_account_id FROM handovers)";
            let params = [text(&account_id), Param::from(contact_id.as_deref()), Param::from(sub_account_id.as_deref())];
            tx.query(
                &format!(
                    "UPDATE consent_confirmations c SET reply = NULL FROM consent_entries e
             WHERE c.account_id = e.account_id AND c.entry_id = e.id AND e.account_id = ANY ({accounts}) AND e.contact_id = $2 AND e.recorded_in = $3"
                ),
                &params,
            )
            .await?;
            tx.query(
                &format!(
                    "UPDATE consent_entries SET contact_id = NULL, destination = NULL, words = NULL, note = NULL, erased = true,
               evidence = CASE WHEN evidence ? 'confirmation' AND evidence->'confirmation' <> 'null'::jsonb
                 THEN jsonb_build_object('confirmation', (evidence->'confirmation') || '{{\"reply\": null}}'::jsonb) ELSE '{{}}'::jsonb END
                 || CASE WHEN evidence ? 'startedTicked' THEN jsonb_build_object('startedTicked', evidence->'startedTicked') ELSE '{{}}'::jsonb END
             WHERE account_id = ANY ({accounts}) AND contact_id = $2 AND recorded_in = $3"
                ),
                &params,
            )
            .await?;
            Ok(())
        })
        .await;
        if let Err(error) = applied {
            done = Err(error);
        }
    }
    done
}

#[cfg(feature = "harness")]
pub(crate) fn harness(module: madops_base::Module) -> madops_base::Module {
    use std::sync::Arc;
    use tokio::sync::Mutex;
    use tokio::task::JoinSet;
    use tokio::time::{Duration, sleep};

    struct Follower(Mutex<JoinSet<()>>);

    module
        .at_start(CONSUMER, |platform| async move {
            if madops_base::harness::bridge(&platform.seams).is_none() {
                return Ok(());
            }
            let mut tasks = JoinSet::new();
            let database = platform.database;
            tasks.spawn(async move {
                loop {
                    if let Err(error) = follow(&database).await {
                        madops_base::front::harness::unexpected(&error.to_string(), "consent.erasures (follower)");
                    }
                    sleep(Duration::from_millis(50)).await;
                }
            });
            platform.seams.put(Arc::new(Follower(Mutex::new(tasks))));
            Ok(())
        })
        .at_stop(CONSUMER, |platform| async move {
            if let Some(follower) = platform.seams.find::<Follower>() {
                follower.0.lock().await.shutdown().await;
            }
            Ok(())
        })
}
