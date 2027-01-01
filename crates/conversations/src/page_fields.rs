// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::seams::declared::conversations::{ChannelError, PageChannel, PageFieldsPort, PageRevoked, PageSubscribe, page_fields};
use madops_base::seams::relay::handle_of;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde_json::Value;

use crate::tools::channels::account_key;
use crate::util::{Row, arr, one_of, p, rows_of, s, strings, text};

pub const PAGE_FIELDS_WORKER: &str = "conversations.page-fields";
const SOURCE: &str = "conversations.meta-page-fields";
pub const TICK_MS: u64 = 60_000;
const HOUR_MS: i64 = 3_600_000;
const EVERY_MS: i64 = 24 * HOUR_MS;

const LIVE: &str = "a.channel IN ('facebook', 'instagram') AND a.deleted_at IS NULL AND a.status NOT IN ('disconnected', 'revoked') AND a.key_secret_id IS NOT NULL";
pub const PLACE_LIVE: &str = "tenancy.sub_account_live(a.account_id, a.sub_account_id)
  AND EXISTS (SELECT 1 FROM sub_accounts s WHERE s.account_id = a.account_id AND s.id = a.sub_account_id AND s.paused_at IS NULL)
  AND EXISTS (SELECT 1 FROM accounts c WHERE c.id = a.account_id AND c.closed_at IS NULL AND c.purged_at IS NULL)";

static TICKS: AtomicU64 = AtomicU64::new(0);
static NEXT: Mutex<Option<i64>> = Mutex::new(None);
static STOPPED_AT: Mutex<Option<String>> = Mutex::new(None);

fn recorded(fields: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for field in fields {
        if !out.contains(field) {
            out.push(field.clone());
        }
    }
    out.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out
}

fn label(channel: &str) -> &'static str {
    if channel == "facebook" { "Messenger" } else { "Instagram" }
}

fn channel_of(channel: &str) -> PageChannel {
    if channel == "facebook" { PageChannel::Facebook } else { PageChannel::Instagram }
}

async fn keep_fields(platform: &Platform, ctx: &TenantContext, found: &Row, key_id: &str, fields: &[String]) -> Result<(), ChannelError> {
    if matches!(found.get("webhook_fields"), Some(had @ Value::Array(_)) if strings(had) == fields) {
        return Ok(());
    }
    let update = "UPDATE channel_accounts SET webhook_fields = $4::text[] WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND key_secret_id = $5";
    let params = vec![p(s(found, "sub_account_id")), p(s(found, "account_id")), p(s(found, "id")), arr(fields), p(key_id)];
    platform.database.with_side_tenant(ctx, |db| async move { rows_of(&db, update, &params).await }).await?;
    Ok(())
}

async fn renew(platform: &Platform, port: &Arc<dyn PageFieldsPort>, found: &Row, fields: &[String]) -> Result<(), ChannelError> {
    let (account_id, sub_account_id, id, channel) = (s(found, "account_id"), s(found, "sub_account_id"), s(found, "id"), s(found, "channel"));
    let ctx = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, "conversations.page-fields"), 1);
    let still_sql = format!("SELECT 1 FROM channel_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND {LIVE} AND {PLACE_LIVE}");
    let params = vec![p(sub_account_id.clone()), p(account_id.clone()), p(id.clone())];
    let still = platform.database.system(|db| async move { rows_of(&db, &still_sql, &params).await }).await?;
    if still.is_empty() {
        return Ok(());
    }
    let open_sql = format!("SELECT a.* FROM channel_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND {LIVE}");
    let params = vec![p(sub_account_id.clone()), p(account_id.clone()), p(id.clone())];
    let opened = platform
        .database
        .with_side_tenant(&ctx, |db| async move {
            let Some(row) = one_of(&db, &open_sql, &params).await? else { return Ok(None) };
            let Some(account) = text(&row, "external_id").filter(|a| !a.is_empty()) else { return Ok(None) };
            let key = account_key(&db, &row).await?;
            Ok(key.map(|key| (key, s(&row, "key_secret_id"), account)))
        })
        .await?;
    let Some((key, key_id, account)) = opened else { return Ok(()) };
    if handle_of(Some(&key)).is_some() {
        return Ok(());
    }
    let page = PageSubscribe { channel: channel_of(&channel), account, key };
    let gone = match port.subscribed(&page).await {
        Ok(Ok(now)) if fields.iter().all(|field| now.contains(field)) => return keep_fields(platform, &ctx, found, &key_id, &recorded(&now)).await,
        Ok(Ok(_)) => None,
        Ok(Err(reason)) => Some(reason),
        Err(error) if error.kind.as_deref() == Some("revoked") => Some(error.error.to_string()),
        Err(error) => return Err(error),
    };
    if let Some(reason) = gone {
        let revoked = PageRevoked { channel: page.channel, account: page.account, reason, at: platform.now() as f64 };
        return port.revoked(&revoked).await.transpose().map(|_| ()).map_err(Into::into);
    }
    let took = port.subscribe_detailed(&page).await?;
    let kept = recorded(&took.fields);
    keep_fields(platform, &ctx, found, &key_id, &kept).await?;
    if let Some(refused) = took.refused {
        let missing: Vec<&str> = fields.iter().filter(|field| !kept.contains(field)).map(String::as_str).collect();
        report_error(SOURCE, &format!("{} account {id} in Sub-account {sub_account_id}: its Page took no {} ({refused}); asked again at the next pass.", label(&channel), missing.join(", ")));
    }
    Ok(())
}

pub fn throttled_for(error: &ChannelError) -> Option<i64> {
    (error.kind.as_deref() == Some("throttled")).then(|| error.retry_after_seconds.map_or(HOUR_MS, |seconds| (seconds * 1000).max(HOUR_MS)))
}

async fn pass(platform: &Platform, port: &Arc<dyn PageFieldsPort>) -> Result<Option<i64>, Error> {
    let fields = recorded(&port.fields());
    let sql = format!(
        "SELECT a.account_id, a.sub_account_id, a.id, a.channel, a.webhook_fields, a.external_id FROM channel_accounts a
      WHERE {LIVE} AND {PLACE_LIVE}
      ORDER BY a.created_at, a.id"
    );
    let mut rows = platform.database.system(|db| async move { rows_of(&db, &sql, &[]).await }).await?;
    let stopped_at = STOPPED_AT.lock().ok().and_then(|at| at.clone());
    if let Some(start) = stopped_at.and_then(|id| rows.iter().position(|row| s(row, "id") == id)) {
        rows.rotate_left(start);
    }
    for found in rows {
        let Err(error) = renew(platform, port, &found, &fields).await else { continue };
        report_error(
            SOURCE,
            &format!(
                "{} account {} in Sub-account {}: its Page was not subscribed to our webhooks again; asked again at the next pass: {}",
                label(&s(&found, "channel")),
                s(&found, "id"),
                s(&found, "sub_account_id"),
                error.error
            ),
        );
        if let Some(wait) = throttled_for(&error) {
            if let Ok(mut at) = STOPPED_AT.lock() {
                *at = Some(s(&found, "id"));
            }
            return Ok(Some(wait));
        }
    }
    if let Ok(mut at) = STOPPED_AT.lock() {
        *at = None;
    }
    Ok(None)
}

pub async fn page_fields_tick(platform: Platform) -> Result<(), Error> {
    let Some(port) = page_fields(&platform.seams) else { return Ok(()) };
    if TICKS.fetch_add(1, Ordering::SeqCst) == 0 {
        return Ok(());
    }
    let due = NEXT.lock().map(|next| next.is_none_or(|at| platform.now() >= at)).unwrap_or(true);
    if !due {
        return Ok(());
    }
    let wait = pass(&platform, &port).await.unwrap_or_else(|error| {
        report_error(SOURCE, &error.to_string());
        None
    });
    if let Ok(mut next) = NEXT.lock() {
        *next = Some(platform.now() + wait.map_or(EVERY_MS, |wait| wait.min(EVERY_MS)));
    }
    Ok(())
}
