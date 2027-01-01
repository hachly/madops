// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use madops_base::Platform;
use madops_base::db::{Database, Db, Param};
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::indexmap::IndexMap;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::outbox::{ACCOUNT_NOW, Applied, Connect, EventBody, EventRef, OUTBOX_RETENTION_MS, OutboxEvent, PollResult, Publish, RelayOptions, SnapshotRelay, apply_once, under_account_now};
use madops_base::seams::declared::reporting::{FactOf, Projection};
use serde_json::{Map, Value};

use crate::registry::{Registry, projections_of};

pub const CONSUMER: &str = "reporting.metrics";

const CHANGE_DATA: &str = "coalesce(l.after, '{}'::jsonb) || jsonb_build_object('id', l.record_id, 'version', l.version_after::text,
  'deleted', l.after IS NULL OR l.after ->> 'deleted_at' IS NOT NULL)";

const PUT_FACT: &str = "INSERT INTO metric_facts (sub_account_id, account_id, metric, id, at, on_date, at_other, value, currency, contact_id, dims, deleted, updated_at)
     VALUES ($1, $2, $3, coalesce((SELECT replace($4::text, e.contact_id::text, gen_random_uuid()::text) FROM contact_erasures e
         WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.contact_id::text = ANY (string_to_array($4::text, ':')) LIMIT 1), $4::text), $5, $12, $6, $7, $8, public.contact_kept($1, $2, $9), $10, $11, now())
     ON CONFLICT (sub_account_id, account_id, metric, id) DO UPDATE SET at = EXCLUDED.at, on_date = EXCLUDED.on_date, at_other = EXCLUDED.at_other, value = EXCLUDED.value,
       currency = EXCLUDED.currency, contact_id = EXCLUDED.contact_id, dims = EXCLUDED.dims, deleted = EXCLUDED.deleted, updated_at = now()
     WHERE EXCLUDED.metric NOT IN ('ad-campaign-catalogue', 'ad-account-catalogue') OR coalesce((metric_facts.dims ->> 'catalogueVersion')::bigint, 0) <= (EXCLUDED.dims ->> 'catalogueVersion')::bigint";

struct Fact {
    of: FactOf,
    fact: String,
}

fn fact_rows(projection: &Projection, data: &Map<String, Value>, at: i64) -> Vec<Fact> {
    let row = |data: &Map<String, Value>| {
        let of = (projection.project)(data, &iso_ms(at))?;
        let at_bad = of.at.as_deref().is_none_or(|at| date_parse(at).is_none());
        (of.on.is_none() != at_bad).then(|| Fact { of, fact: projection.fact.clone() })
    };
    let Some(list) = &projection.each else { return row(data).into_iter().collect() };
    let mut entry = data.clone();
    let entries = entry.remove(list);
    entries
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|each| {
            entry.extend(each.as_object()?.clone());
            row(&entry)
        })
        .collect()
}

fn instant(text: &str) -> Param {
    date_parse(text).map_or_else(|| Param::Text(text.to_owned()), |ms| Param::Text(iso_ms(ms)))
}

fn at_other_of(of: &FactOf) -> Option<&str> {
    of.at_other.as_ref().and_then(Option::as_deref).filter(|s| !s.is_empty())
}

fn dims_of(of: &FactOf) -> Value {
    Value::Object(of.dims.iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect())
}

async fn put_fact(db: &Db, sub: &str, account: &str, fact: &Fact) -> Result<(), Error> {
    let of = &fact.of;
    let at = match (&of.on, &of.at) {
        (None, Some(at)) => instant(at),
        _ => Param::Null,
    };
    db.query(
        PUT_FACT,
        &[
            Param::from(sub),
            Param::from(account),
            Param::from(fact.fact.as_str()),
            Param::from(of.id.as_str()),
            at,
            at_other_of(of).map_or(Param::Null, instant),
            Param::from(of.value.unwrap_or(1.0)),
            Param::from(of.currency.clone().flatten()),
            Param::from(of.contact_id.clone().flatten()),
            Param::json(&dims_of(of)),
            Param::from(of.deleted.unwrap_or(false)),
            Param::from(of.on.clone()),
        ],
    )
    .await?;
    Ok(())
}

async fn mend(db: &Db, sub: &str, account: &str, fact: &Fact) -> Result<bool, Error> {
    let held = db
        .query_opt(
            "SELECT at, to_char(on_date, 'YYYY-MM-DD') AS on_date, at_other, value::text AS value, currency, contact_id, public.contact_kept($1, $2, $5) AS kept_id, dims, deleted FROM metric_facts
    WHERE sub_account_id = $1 AND account_id = $2 AND metric = $3 AND id = $4",
            &[
                Param::from(sub),
                Param::from(account),
                Param::from(fact.fact.as_str()),
                Param::from(fact.of.id.as_str()),
                Param::from(fact.of.contact_id.clone().flatten()),
            ],
        )
        .await?;
    let of = &fact.of;
    if let Some(kept) = &held {
        let before = kept.value("dims").get("catalogueVersion").cloned();
        let after = of.dims.as_ref().and_then(|d| d.get("catalogueVersion")).cloned();
        if let (Some(Value::String(before)), Some(Value::String(after))) = (before, after) {
            if digits(&before) && digits(&after) && bigger(&before, &after) {
                return Ok(false);
            }
        }
    }
    let want_at = match (&of.on, &of.at) {
        (None, Some(at)) => Some(date_parse(at)),
        _ => None,
    };
    let want_other = at_other_of(of).map(date_parse);
    let want_dims = sorted_entries(&dims_of(of));
    let same = held.as_ref().is_some_and(|kept| {
        kept.ms("at").map(Some) == want_at
            && kept.str("on_date") == of.on
            && kept.ms("at_other").map(Some) == want_other
            && kept.string("value").parse::<f64>().ok() == Some(of.value.unwrap_or(1.0))
            && kept.str("currency") == of.currency.clone().flatten()
            && kept.str("contact_id") == kept.str("kept_id")
            && sorted_entries(&kept.value("dims")) == want_dims
            && kept.bool("deleted") == Some(of.deleted.unwrap_or(false))
    });
    if same {
        return Ok(false);
    }
    let erased = db
        .query_opt(
            "SELECT 1 FROM contact_erasures WHERE sub_account_id = $1 AND account_id = $2 AND contact_id::text = ANY (string_to_array($3::text, ':'))",
            &[Param::from(sub), Param::from(account), Param::from(of.id.as_str())],
        )
        .await?;
    if erased.is_some() {
        return Ok(false);
    }
    put_fact(db, sub, account, fact).await?;
    Ok(true)
}

fn passed_over(event_id: &str, error: &Error) -> bool {
    let unfit = matches!(error, Error::Db(refused) if refused.code().is_some_and(|code| code.starts_with("22") || code.starts_with("23")));
    if unfit {
        report_error(CONSUMER, &format!("Event {event_id} is not counted: {error}"));
    }
    unfit
}

pub struct Facts {
    last_day: Mutex<Option<String>>,
    due: tokio::sync::Mutex<()>,
    passing: tokio::sync::Mutex<()>,
    relay: OnceLock<SnapshotRelay>,
    projections: OnceLock<IndexMap<String, Vec<Projection>>>,
}

fn day_of(at: i64) -> String {
    iso_ms(at)[..10].to_owned()
}

impl Facts {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { last_day: Mutex::new(None), due: tokio::sync::Mutex::new(()), passing: tokio::sync::Mutex::new(()), relay: OnceLock::new(), projections: OnceLock::new() })
    }

    pub fn start(&self, now: i64) {
        let mut last = self.last_day.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_none() {
            *last = Some(day_of(now));
        }
    }

    fn projections(&self, registry: &Registry) -> &IndexMap<String, Vec<Projection>> {
        self.projections.get_or_init(|| projections_of(registry))
    }

    pub async fn apply(&self, platform: &Platform, registry: &Registry, events: &[OutboxEvent]) -> Result<usize, Error> {
        let projections = self.projections(registry);
        let mut applied = 0;
        let events = under_account_now(&Database::borrow(&platform.database.migrator).await?, events).await?;
        for event in &events {
            let Some(sub) = event.sub_account_id.clone() else { continue };
            let key = match &event.body {
                EventBody::Business(b) => b.type_.clone(),
                EventBody::Change(c) => format!("change/{}", c.record_kind),
            };
            let Some(wanted) = projections.get(&key) else { continue };
            let reference = EventRef { event_id: event.event_id.clone(), account_id: event.account_id.clone(), sub_account_id: Some(sub.clone()) };
            let account = event.account_id.clone();
            let result = apply_once(&platform.database.migrator, CONSUMER, &reference, |tx| async move {
                let data = match &event.body {
                    EventBody::Business(b) => Some(b.data.clone()),
                    EventBody::Change(c) => tx
                        .query_opt(
                            &format!(
                                "SELECT {CHANGE_DATA} AS data FROM activity_log_lines l
            WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.entry_id = $3 AND l.record_kind = $4 AND l.record_id = $5 AND l.version_after = $6"
                            ),
                            &[
                                Param::from(account.as_str()),
                                Param::from(sub.as_str()),
                                Param::from(event.activity_id.clone()),
                                Param::from(c.record_kind.as_str()),
                                Param::from(c.record_id.as_str()),
                                Param::from(c.version),
                            ],
                        )
                        .await?
                        .and_then(|row| row.value("data").as_object().cloned()),
                };
                let Some(data) = data else { return Ok(()) };
                let mut facts: Vec<Fact> = wanted.iter().flat_map(|p| fact_rows(p, &data, event.created_at)).collect();
                facts.sort_by(|a, b| (&a.fact, &a.of.id).cmp(&(&b.fact, &b.of.id)));
                for fact in &facts {
                    put_fact(&tx, &sub, &account, fact).await?;
                }
                Ok(())
            })
            .await;
            match result {
                Err(error) if passed_over(&event.event_id, &error) => {}
                result => applied += usize::from(result? == Applied::Applied),
            }
        }
        Ok(applied)
    }

    pub async fn reconcile(&self, platform: &Platform, registry: &Registry) -> Result<usize, Error> {
        let projections = self.projections(registry);
        let types: Vec<String> = projections.keys().cloned().collect();
        if types.is_empty() {
            return Ok(0);
        }
        let changes: Vec<String> = types.iter().filter_map(|t| t.strip_prefix("change/").map(str::to_owned)).collect();
        let db = Database::borrow(&platform.database.migrator).await?;
        let rows = db
            .query(
                &format!(
                    "SELECT e.event_id, e.sub_account_id, {ACCOUNT_NOW} AS account_id, e.event_type, e.data, e.created_at, e.txid::text::numeric AS txid, e.seq FROM outbox_events e
        WHERE e.kind = 'business' AND e.event_type = ANY ($1::text[]) AND e.sub_account_id IS NOT NULL AND e.created_at > now() - make_interval(secs => $2::double precision / 1000)
        UNION ALL
        SELECT e.event_id, e.sub_account_id, {ACCOUNT_NOW}, 'change/' || e.record_kind, {CHANGE_DATA}, e.created_at, e.txid::text::numeric AS txid, e.seq FROM outbox_events e
          JOIN activity_log_lines l ON l.account_id = {ACCOUNT_NOW} AND l.sub_account_id = e.sub_account_id AND l.entry_id = e.activity_id
           AND l.record_kind = e.record_kind AND l.record_id = e.record_id AND l.version_after = e.record_version
        WHERE e.kind = 'change' AND e.record_kind = ANY ($3::text[]) AND e.sub_account_id IS NOT NULL AND e.created_at > now() - make_interval(secs => $2::double precision / 1000)
        ORDER BY txid, seq"
                ),
                &[Param::from(types), Param::from(OUTBOX_RETENTION_MS), Param::from(changes)],
            )
            .await?;
        let mut latest: IndexMap<String, (String, String, String, Fact)> = IndexMap::new();
        for row in &rows {
            let sub = row.string("sub_account_id");
            let account = row.string("account_id");
            let data = row.value("data").as_object().cloned().unwrap_or_default();
            let at = row.ms("created_at").unwrap_or(0);
            for p in projections.get(&row.string("event_type")).into_iter().flatten() {
                for fact in fact_rows(p, &data, at) {
                    latest.insert(format!("{sub}/{account}/{}/{}", fact.fact, fact.of.id), (row.string("event_id"), sub.clone(), account.clone(), fact));
                }
            }
        }
        let mut rebuilt = 0;
        for (event_id, sub, account, fact) in latest.values() {
            match mend(&db, sub, account, fact).await {
                Err(error) if passed_over(event_id, &error) => {}
                mended => rebuilt += usize::from(mended?),
            }
        }
        Ok(rebuilt)
    }

    pub async fn run_due(&self, platform: &Platform, registry: &Registry) -> Result<usize, Error> {
        let _due = self.due.lock().await;
        let today = day_of(platform.now());
        {
            let mut last = self.last_day.lock().unwrap_or_else(PoisonError::into_inner);
            if last.is_none() || last.as_deref() == Some(today.as_str()) {
                *last = Some(today);
                return Ok(0);
            }
        }
        let rebuilt = self.reconcile(platform, registry).await?;
        *self.last_day.lock().unwrap_or_else(PoisonError::into_inner) = Some(today);
        Ok(rebuilt)
    }

    fn relay(self: &Arc<Self>, platform: &Platform, registry: Arc<Registry>) -> Result<&SnapshotRelay, Error> {
        if let Some(relay) = self.relay.get() {
            return Ok(relay);
        }
        let own = relay_url(platform).and_then(|url| madops_base::db::pool(&url, 1, "madops-reporting-metrics").ok());
        let connecting = platform.clone();
        let connect: Connect = Arc::new(move || {
            let platform = connecting.clone();
            let own = own.clone();
            Box::pin(async move {
                Ok(match &own {
                    Some(pool) => Database::borrow(pool).await?,
                    None => Database::borrow(&platform.database.migrator).await?,
                })
            })
        });
        let publishing = platform.clone();
        let facts = self.clone();
        let publish: Publish = Arc::new(move |events, _signal| {
            let platform = publishing.clone();
            let facts = facts.clone();
            let registry = registry.clone();
            Box::pin(async move {
                facts.apply(&platform, &registry, &events).await?;
                Ok(())
            })
        });
        let mut options = RelayOptions::new(CONSUMER, connect, publish);
        options.idle_ms = Some(250);
        options.retry_ms = Some(1000);
        let made = SnapshotRelay::new(options)?;
        Ok(self.relay.get_or_init(|| made))
    }

    pub async fn pass(self: &Arc<Self>, platform: &Platform, registry: Arc<Registry>) -> Result<(), Error> {
        let relay = self.relay(platform, registry)?;
        let _passing = self.passing.lock().await;
        loop {
            match relay.poll_once().await? {
                PollResult::Standby => break,
                PollResult::Published { caught_up, .. } => {
                    if caught_up {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

fn relay_url(platform: &Platform) -> Option<String> {
    madops_base::front::config::installed_config(&platform.seams).map(|config| config.database.migrator.clone())
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn bigger(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    a.len() > b.len() || (a.len() == b.len() && a > b)
}

fn sorted_entries(dims: &Value) -> String {
    let mut entries: Vec<(&String, &Value)> = dims.as_object().map(|m| m.iter().collect()).unwrap_or_default();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    stringify(&Value::Array(entries.into_iter().map(|(k, v)| Value::Array(vec![Value::String(k.clone()), v.clone()])).collect()))
}
