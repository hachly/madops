// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use madops_base_core::db::Database;
use madops_base_core::json::stringify;
use madops_base_core::seams::Seams;
use serde_json::{Map, Value, json};

#[derive(Default)]
pub struct Failures(AtomicU64);

impl Failures {
    pub fn of(seams: &Seams) -> Arc<Failures> {
        if let Some(failures) = seams.find::<Failures>() {
            return failures;
        }
        let failures = Arc::new(Failures::default());
        seams.put(failures.clone());
        failures
    }

    pub fn count(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    pub fn total(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub const READS: [(&str, &str); 6] = [
    (
        "queue_delay_seconds",
        r"SELECT GREATEST(
      coalesce((SELECT extract(epoch FROM now() - min(run_at)) FROM engine.pending WHERE state = 1 AND run_at <= now() AND lease_until < now()), 0),
      coalesce((SELECT extract(epoch FROM now() - min(d.run_at)) FROM engine.dispatch d, (SELECT engine.held_purposes() AS purposes) held
                 WHERE d.state = 0 AND d.run_at <= now() AND d.lease_until < now()
                   AND (d.send_state = 1 OR NOT (held.purposes && ARRAY[d.purpose, '*']))), 0),
      coalesce((SELECT (SELECT extract(epoch FROM now() - o.created_at) FROM outbox_events o
                         WHERE o.txid >= pg_snapshot_xmin(r.base) AND NOT pg_visible_in_snapshot(o.txid, r.base)
                           AND (r.target IS NULL OR NOT pg_visible_in_snapshot(o.txid, r.target) OR (o.txid, o.seq) > (r.after_txid, r.after_seq))
                         ORDER BY o.txid, o.seq LIMIT 1) FROM outbox_relay_positions r WHERE r.relay = 'engine'), 0),
      coalesce((SELECT extract(epoch FROM now() - min(run_at)) FROM engine.scheduled_event s WHERE run_at <= now() AND missed_at IS DISTINCT FROM run_at
                   AND NOT (tool IS NOT DISTINCT FROM 'ad-accounts.sync' AND EXISTS (SELECT 1 FROM public.accounts c WHERE c.id = s.account_id AND c.closed_at IS NOT NULL))), 0)
    )::float8 AS value",
    ),
    (
        "failed_sends",
        r"SELECT count(*)::float8 AS value FROM engine.dispatch
    WHERE state = 0 AND last_error IS NOT NULL AND coalesce(last_error ->> 'code', '') NOT IN ('rate_slot', 'later', 'frozen', 'missed')",
    ),
    (
        "ledger_mismatches",
        r"SELECT count(*)::float8 AS value FROM wallet.internal_alert
    WHERE created_at > now() - interval '1 hour' AND (
      kind IN ('hour_close_failed', 'day_below_cost')
      OR (kind = 'reconciliation_mismatch' AND (coalesce(detail ->> 'missing', '0') <> '0' OR coalesce(detail ->> 'absorbed', '0')::numeric > 1000000))
      OR (kind = 'reconciliation_fee_mismatch' AND (coalesce(detail ->> 'billed', '0') = '0' OR coalesce(detail ->> 'booked', '0') = '0')))",
    ),
    (
        "reconciliations_overdue",
        r"SELECT count(DISTINCT (a.detail ->> 'provider', a.detail ->> 'day'))::float8 AS value FROM wallet.internal_alert a
    WHERE a.kind = 'reconciliation_fetch_failed' AND a.created_at > now() - interval '2 days'
      AND CASE WHEN a.detail ->> 'day' ~ '^\d{4}-\d{2}-\d{2}$' THEN (a.detail ->> 'day')::date END < (now() AT TIME ZONE 'UTC')::date - 7
      AND NOT EXISTS (SELECT 1 FROM wallet.reconciled_day r WHERE r.provider = a.detail ->> 'provider' AND r.day::text = a.detail ->> 'day')",
    ),
    (
        "rates_unread_hours",
        r"SELECT coalesce(max(extract(epoch FROM now() - coalesce(p.whole, p.first)) / 3600), 0)::float8 AS value FROM (
      SELECT provider, min(started_at) AS first,
             max(started_at) FILTER (WHERE outcome IN ('published', 'confirmed')
               AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(unpriced) e WHERE e ->> 'item' LIKE '%:*')) AS whole
        FROM wallet.price_import GROUP BY provider HAVING max(started_at) > now() - interval '8 days') p",
    ),
    (
        "connections_stale",
        r"WITH last (account_id, sub_account_id, at, within) AS (
      SELECT account_id, sub_account_id, synced_at, interval '6 hours' FROM mail_sync.sign_ins WHERE status = 'live'
      UNION ALL
      SELECT o.account_id, o.sub_account_id, coalesce((o.data ->> 'lastSyncedAt')::timestamptz, o.created_at), interval '6 hours'
        FROM calendar_objects o JOIN calendar_providers.sign_ins s ON s.ref = o.data ->> 'account'
       WHERE o.kind = 'calendar-connection' AND o.deleted_at IS NULL AND o.data ->> 'status' = 'connected' AND o.data ->> 'kind' = 'calendar' AND s.provider <> 'icloud'
      UNION ALL
      SELECT account_id, sub_account_id, greatest(synced_at, connected_at), interval '24 hours' FROM social_accounts WHERE status = 'connected' AND synced_at IS NOT NULL
      UNION ALL
      SELECT account_id, sub_account_id, greatest(synced_at, connected_at), interval '24 hours' FROM review_sources WHERE status = 'connected' AND synced_at IS NOT NULL
      UNION ALL
      SELECT account_id, sub_account_id, greatest(synced_at, connected_at), interval '24 hours' FROM ad_accounts WHERE status = 'connected' AND synced_at IS NOT NULL)
    SELECT count(*)::float8 AS value FROM last
      JOIN public.sub_accounts s ON s.account_id = last.account_id AND s.id = last.sub_account_id AND s.deleted_at IS NULL AND s.paused_at IS NULL
      JOIN public.accounts c ON c.id = s.account_id AND c.closed_at IS NULL AND c.purged_at IS NULL
     WHERE last.at < now() - last.within",
    ),
];

async fn read(database: &Database) -> Map<String, Value> {
    let mut signals = Map::new();
    for (name, sql) in READS {
        let value = async {
            let db = Database::borrow(&database.migrator).await?;
            let rows = db.query(sql, &[]).await?;
            Ok::<f64, madops_base_core::error::Error>(rows.first().and_then(|r| r.f64("value")).unwrap_or(0.0))
        };
        signals.insert(name.to_owned(), value.await.map_or(Value::Null, |v| json!(v)));
    }
    signals
}

pub struct Signals(tokio::task::JoinHandle<()>);

impl Signals {
    pub fn stop(&self) {
        self.0.abort();
    }
}

pub fn start_signals(database: Database, failures: Arc<Failures>, every_ms: Option<u64>) -> Signals {
    let every = Duration::from_millis(every_ms.unwrap_or(60_000));
    Signals(tokio::spawn(async move {
        let mut reported = failures.total();
        let mut ticks = tokio::time::interval(every);
        loop {
            ticks.tick().await;
            let mut signals = read(&database).await;
            let total = failures.total();
            signals.insert("permission_failures".into(), json!(total - reported));
            reported = total;
            crate::log::output(&stringify(&json!({ "severity": "INFO", "message": "ops.signals", "signals": Value::Object(signals) })));
        }
    }))
}
