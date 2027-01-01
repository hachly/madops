// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::json::iso_ms;
use madops_base::seams::declared::conversations::{ChannelError, PageFieldsPort, page_fields};
use madops_base::seams::relay::handle_of;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use serde_json::{Value, json};

use crate::page_fields::{PLACE_LIVE, throttled_for};
use crate::tools::channels::account_key;
use crate::util::{Row, arr, get, one_of, p, rows_of, s};

pub const STANDING_WORKER: &str = "conversations.channel-standing";
pub const FIRST_MS: u64 = 5 * 60_000;
pub const EVERY_MS: u64 = 30 * 60_000;
const PARTS: i64 = 48;
static LAST_PART: AtomicI64 = AtomicI64::new(0);
static META_FROM: AtomicI64 = AtomicI64::new(0);

const LIVE: &str = "a.channel IN ('whatsapp', 'telegram') AND a.deleted_at IS NULL AND a.status NOT IN ('disconnected', 'revoked') AND a.key_secret_id IS NOT NULL AND a.external_id IS NOT NULL";
const WAITS: &str = "(a.status = 'failing' OR (a.channel = 'telegram' AND a.status_reason IS NOT NULL) OR (a.channel = 'whatsapp' AND (a.standing->>'businessVerification' IS DISTINCT FROM 'verified' OR a.standing->>'nameStatus' = 'pending-review'
    OR EXISTS (SELECT 1 FROM whatsapp_templates t WHERE t.sub_account_id = a.sub_account_id AND t.account_id = a.account_id AND t.channel_account_id = a.id AND t.status = 'pending' AND t.deleted_at IS NULL))))";
const TEMPLATES: &str = "SELECT t.name, t.language, t.header, t.body, t.buttons, t.category, t.status, coalesce(c.at, t.created_at) > now() - interval '1 day' AS lately FROM whatsapp_templates t
  LEFT JOIN LATERAL (SELECT max(e.at) AS at FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
    WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'whatsapp-template' AND l.record_id = t.id) c ON true
  WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.channel_account_id = $3 AND t.deleted_at IS NULL AND t.status <> 'draft' AND coalesce(c.at, t.created_at) < now() - interval '10 minutes'";

struct Opened {
    row: Row,
    key: String,
    templates: Vec<Row>,
}

async fn open(platform: &Platform, found: &Row, held: Option<String>) -> Result<Option<Opened>, Error> {
    let (account_id, sub_account_id) = (s(found, "account_id"), s(found, "sub_account_id"));
    let ctx = TenantContext::new(account_id.clone(), Some(sub_account_id.clone()), Principal::new(PrincipalKind::System, STANDING_WORKER), 1);
    let sql = format!("SELECT a.* FROM channel_accounts a WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 AND {LIVE}");
    let params = vec![p(sub_account_id), p(account_id), p(s(found, "id"))];
    platform
        .database
        .with_side_tenant(&ctx, |db| async move {
            let Some(row) = one_of(&db, &sql, &params).await? else { return Ok(None) };
            if held.is_some_and(|held| held != s(&row, "key_secret_id")) {
                return Ok(None);
            }
            let Some(key) = account_key(&db, &row).await? else { return Ok(None) };
            let templates = if s(&row, "channel") == "whatsapp" { rows_of(&db, TEMPLATES, &params).await? } else { Vec::new() };
            Ok(Some(Opened { row, key, templates }))
        })
        .await
}

async fn read_again(platform: &Platform, port: Option<&Arc<dyn PageFieldsPort>>, found: &Row) -> Result<(), ChannelError> {
    let Some(Opened { row, key, templates }) = open(platform, found, None).await? else { return Ok(()) };
    if handle_of(Some(&key)).is_some() {
        return Ok(());
    }
    let port = port.filter(|_| s(&row, "channel") == "whatsapp");
    let account = s(&row, "external_id");
    let said = match port {
        None => crate::telegram::read_webhook(platform, &key).await?,
        Some(port) => match port.read_standing(&account, &key, !templates.is_empty()).await {
            Err(error) if error.kind.as_deref() == Some("revoked") => json!({ "revoked": error.error.to_string() }),
            said => said?,
        },
    };
    let asked = get(&row, "version").clone();
    let Some(Opened { row, templates, .. }) = open(platform, found, Some(s(&row, "key_secret_id"))).await? else { return Ok(()) };
    let Some(port) = port else { return crate::telegram::tell_webhook(platform, &row, &said).await };
    let standing = get(&row, "standing");
    let barred = standing.get("restrictedUntil").and_then(Value::as_str).is_some_and(|until| until > iso_ms(platform.now()).as_str());
    let unchanged = *get(&row, "version") == asked;
    let kept = json!({ "unchanged": unchanged, "mayHeal": s(&row, "status") == "failing" && unchanged && !barred, "standing": standing, "quality": get(&row, "quality"), "templates": templates });
    port.tell_standing(&account, &said, &kept).await
}

pub async fn standing_pass(platform: &Platform, parts: &[i64]) -> Result<(), Error> {
    let port = page_fields(&platform.seams);
    let turns: Vec<String> = parts.iter().map(|part| part.rem_euclid(PARTS).to_string()).collect();
    let turns = arr(&turns);
    let sql = format!(
        "SELECT a.account_id, a.sub_account_id, a.id, a.channel FROM channel_accounts a
      WHERE {LIVE} AND ({WAITS} OR cardinality($1::text[]) = 0 OR (((hashtext(a.id::text) % {PARTS}) + {PARTS}) % {PARTS})::text = ANY($1::text[])) AND {PLACE_LIVE} ORDER BY random()"
    );
    let rows = platform.database.system(|db| async move { rows_of(&db, &sql, &[turns]).await }).await?;
    let mut whatsapp = port.is_some() && platform.now() >= META_FROM.load(Ordering::SeqCst);
    for found in rows {
        let channel = s(&found, "channel");
        if channel == "whatsapp" && !whatsapp {
            continue;
        }
        let Err(error) = read_again(platform, port.as_ref(), &found).await else { continue };
        if error.code.as_deref().and_then(|code| code.parse::<u16>().ok()).is_some_and(|code| code == 10 || (200..300).contains(&code)) {
            continue;
        }
        report_error(STANDING_WORKER, &format!("{channel} account {} was not read again: {}", s(&found, "id"), error.error));
        if let Some(wait) = throttled_for(&error) {
            META_FROM.store(platform.now() + wait, Ordering::SeqCst);
            whatsapp = false;
        }
    }
    Ok(())
}

pub async fn standing_tick(platform: Platform) -> Result<(), Error> {
    let part = platform.now().div_euclid(EVERY_MS as i64);
    let last = LAST_PART.swap(part, Ordering::SeqCst);
    let from = if last == 0 { part } else { (last + 1).clamp(part - PARTS + 1, part) };
    standing_pass(&platform, &(from..=part).collect::<Vec<_>>()).await
}
