// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::outbox::{UndoLine, unchanged_since};
use madops_base::params;
use madops_base::record::hooks::count_moves;
use madops_base::record::{AfterProvider, MergeCheck, Place, RecordMerge, RecordUndoTarget, Restored, UndoItem};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::common::{RowPlace, db_of, invalid, log_row, snap, sql_one, sql_rows, table_of};
use crate::util::{arr, get, n, numf, s, st};

const MOVES: [&str; 8] = ["invoice", "payment", "order", "checkout", "subscription", "invoice-schedule", "saved-card", "gift-card"];

const MOVING: [(&str, &str); 7] = [
    (
        "invoices",
        "SELECT (SELECT count(*) FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL)
              + (SELECT count(*) FROM payments.schedules WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL) AS n",
    ),
    ("payments", "SELECT count(*) AS n FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL"),
    ("orders", "SELECT count(*) AS n FROM payments.orders WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL"),
    ("subscriptions", "SELECT count(*) AS n FROM payments.subscriptions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL"),
    ("cards", "SELECT count(*) AS n FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL"),
    (
        "documents",
        "SELECT count(DISTINCT r.document_id) AS n FROM payments.document_recipients r
           JOIN payments.documents d ON d.sub_account_id = r.sub_account_id AND d.account_id = r.account_id AND d.id = r.document_id
          WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.contact_id = $3 AND r.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status NOT IN ('draft', 'sent')",
    ),
    ("giftCards", "SELECT count(*) AS n FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND deleted_at IS NULL"),
];

const MOVE_PASSES: usize = 4;

async fn moved_row(ctx: &Ctx, place: &Place, kind: &str, table: &str, column: &str, id: &str, to: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let row_place = RowPlace::from(place);
    let before = snap(db, kind, &row_place, id, false).await?;
    db.query(
        &format!("UPDATE payments.{table} SET {column} = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, to],
    )
    .await?;
    log_row(ctx, kind, &row_place, id, before.as_ref()).await?;
    Ok(())
}

async fn follow_company_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    let db = db_of(ctx)?;
    for (kind, table) in [("invoice", "invoices"), ("invoice-schedule", "schedules")] {
        let found = sql_rows(
            db,
            &format!("SELECT id FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND company_id = $3 ORDER BY id FOR UPDATE"),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
        )
        .await?;
        for row in &found {
            moved_row(ctx, place, kind, table, "company_id", &st(row, "id"), &merge.kept_id).await?;
        }
    }
    Ok(())
}

pub async fn follow_payments_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    if merge.kind == "company" {
        return follow_company_merge(&ctx, &place, &merge).await;
    }
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(&ctx)?;
    for _ in 0..MOVE_PASSES {
        let mut moved = 0;
        for kind in MOVES {
            let table = table_of(kind);
            let found = sql_rows(
                db,
                &format!("SELECT id FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE"),
                params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
            )
            .await?;
            for row in &found {
                moved_row(&ctx, &place, kind, table, "contact_id", &st(row, "id"), &merge.kept_id).await?;
            }
            moved += found.len();
        }
        if moved == 0 {
            break;
        }
    }
    let drafts = sql_rows(
        db,
        "SELECT id, recipients FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND state = 'draft' AND recipient_tokens = '[]'::jsonb
        AND recipients @> jsonb_build_array(jsonb_build_object('contactId', $3::text)) ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
    )
    .await?;
    for draft in &drafts {
        let ids = crate::util::unique(arr(draft, "recipients").iter().map(|r| {
            let id = crate::util::js_string(get(r, "contactId"));
            if id == merge.merged_id { merge.kept_id.clone() } else { id }
        }));
        let draft_id = st(draft, "id");
        let row_place = RowPlace::from(&place);
        let before = snap(db, "estimate", &row_place, &draft_id, false).await?;
        let recipients: Vec<Value> = ids.iter().map(|contact_id| json!({ "contactId": contact_id })).collect();
        db.query(
            "UPDATE payments.estimates SET recipients = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), draft_id.as_str(), madops_base::json::stringify(&Value::Array(recipients))],
        )
        .await?;
        log_row(&ctx, "estimate", &row_place, &draft_id, before.as_ref()).await?;
    }
    follow_review_merge(&ctx, &place, &merge).await
}

async fn follow_review_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let reviews = sql_rows(
        db,
        "SELECT id, product_id, via, deleted_at FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
    )
    .await?;
    let row_place = RowPlace::from(place);
    for review in &reviews {
        let kept = if st(review, "via") != "order-link" || !get(review, "deleted_at").is_null() {
            None
        } else {
            sql_one(
                db,
                "SELECT id FROM payments.product_reviews WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND product_id = $4 AND via = 'order-link' AND deleted_at IS NULL",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.kept_id.as_str(), st(review, "product_id")],
            )
            .await?
        };
        let id = st(review, "id");
        let before = snap(db, "product-review", &row_place, &id, false).await?;
        db.query(
            &format!(
                "UPDATE payments.product_reviews SET contact_id = $4{}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                if kept.is_some() { ", deleted_at = now()" } else { "" }
            ),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), merge.kept_id.as_str()],
        )
        .await?;
        log_row(ctx, "product-review", &row_place, &id, before.as_ref()).await?;
    }
    let links = sql_rows(
        db,
        "SELECT id FROM payments.order_review_links WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
    )
    .await?;
    for link in &links {
        moved_row(ctx, place, "order-review-link", "order_review_links", "contact_id", &st(link, "id"), &merge.kept_id).await?;
    }
    Ok(())
}

static FOUND_WHOLE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn moved_words(kind: &str) -> String {
    match kind {
        "invoice" => "an invoice",
        "payment" => "a payment",
        "order" => "an order",
        "checkout" => "a checkout",
        "subscription" => "a subscription",
        "invoice-schedule" => "a recurring invoice",
        "saved-card" => "a saved card",
        "gift-card" => "a gift card",
        other => other,
    }
    .to_owned()
}

const MOVE: &str = "l.before ? 'contact_id' AND l.after ? 'contact_id' AND l.before->>'contact_id' IS DISTINCT FROM l.after->>'contact_id'";

async fn merge_undone_whole(ctx: &Ctx, place: &Place, kind: &str, record_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let under = sql_one(
        db,
        &format!(
            "SELECT m.entry_id FROM (
        SELECT DISTINCT l.entry_id FROM activity_log_lines l
         WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_kind = $3 AND l.record_id = $4 AND {MOVE}) m
      WHERE EXISTS (
        SELECT 1 FROM pg_catalog.pg_locks k
         WHERE k.locktype = 'advisory' AND k.pid = pg_catalog.pg_backend_pid() AND k.granted AND k.objsubid = 1
           AND ((k.classid::bigint << 32) | k.objid::bigint) = hashtextextended('activity-log.undo:' || $1::text || ':' || m.entry_id::text, 0))
      LIMIT 1"
        ),
        params![place.account_id.as_str(), place.sub_account_id.as_str(), kind, record_id],
    )
    .await?;
    let Some(under) = under else { return Ok(()) };
    let entry_id = st(&under, "entry_id");
    let xact = sql_one(db, "SELECT pg_catalog.pg_current_xact_id()::text AS id", params![]).await?;
    let key = format!("{entry_id}:{}", xact.as_ref().and_then(|x| s(x, "id")).unwrap_or_default());
    if FOUND_WHOLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().is_some_and(|set| set.contains(&key)) {
        return Ok(());
    }
    let kinds: Vec<String> = MOVES.iter().map(|k| (*k).to_owned()).collect();
    let lines = sql_rows(
        db,
        &format!(
            "SELECT l.record_kind, l.record_id, l.version_after FROM activity_log_lines l
      WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.entry_id = $3 AND l.record_kind = ANY($4::text[]) AND {MOVE}
      ORDER BY l.line"
        ),
        params![place.account_id.as_str(), place.sub_account_id.as_str(), entry_id.as_str(), crate::util::ids(&kinds)],
    )
    .await?;
    let mut changed: Vec<(String, i64)> = Vec::new();
    for line in &lines {
        let line_kind = st(line, "record_kind");
        let table = table_of(&line_kind);
        let now = sql_one(
            db,
            &format!("SELECT version FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), st(line, "record_id")],
        )
        .await?;
        let Some(now) = now else { continue };
        let undo_line = UndoLine {
            sub_account_id: Some(place.sub_account_id.clone()),
            record_kind: line_kind.clone(),
            record_id: st(line, "record_id"),
            version_after: numf(get(line, "version_after")),
            after: line.get("after").cloned(),
        };
        if !unchanged_since(db, &undo_line, Some(n(&now, "version") as f64), &[]).await? {
            match changed.iter_mut().find(|(k, _)| *k == line_kind) {
                Some((_, count)) => *count += 1,
                None => changed.push((line_kind, 1)),
            }
        }
    }
    if changed.is_empty() {
        FOUND_WHOLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashSet::new).insert(key);
        return Ok(());
    }
    let what: Vec<String> = changed.iter().map(|(k, _)| moved_words(k)).collect();
    Err(invalid(
        "entryId",
        format!(
            "This merge cannot be undone: {} moved with it changed since (paid, refunded, renewed or edited). Nothing was put back.",
            what.join(", ")
        ),
    )
    .into())
}

struct MergeUndo {
    kind: &'static str,
    inner: Arc<dyn RecordUndoTarget>,
}

#[async_trait]
impl RecordUndoTarget for MergeUndo {
    fn includes(&self) -> Vec<String> {
        self.inner.includes()
    }
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.inner.lock_version(db, place, record_id).await
    }
    fn history_kinds(&self) -> Option<Vec<String>> {
        self.inner.history_kinds()
    }
    fn judges_itself(&self) -> bool {
        self.inner.judges_itself()
    }
    fn only_whole(&self, before: &Value, after: &Value) -> Result<bool, Error> {
        self.inner.only_whole(before, after)
    }
    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.inner.restore(db, place, record_id, state, was, ctx).await
    }
    async fn provider(&self, db: &Db, place: &Place, record_id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        self.inner.provider(db, place, record_id, state, ctx).await
    }
    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        self.inner.describe(db, place, record_id, visibility).await
    }
    fn account(&self) -> Option<(String, RoleAction)> {
        self.inner.account()
    }
    fn owner_of(&self, state: &Value) -> Option<Option<String>> {
        self.inner.owner_of(state)
    }
    fn after(&self) -> Vec<String> {
        self.inner.after()
    }
    fn right(&self) -> Option<(String, RoleAction)> {
        self.inner.right()
    }
    fn owner(&self) -> bool {
        self.inner.owner()
    }
    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        self.inner.may_undo(ctx, place, record_id).await?;
        merge_undone_whole(ctx, place, self.kind, record_id).await
    }
    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        self.inner.after_undo(ctx, place, items).await
    }
}

pub fn merge_undo_targets(targets: Vec<(&'static str, Arc<dyn RecordUndoTarget>)>) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    let mut out: Vec<(&'static str, Arc<dyn RecordUndoTarget>)> = Vec::new();
    for (kind, target) in targets {
        match out.iter_mut().find(|(k, _)| *k == kind) {
            Some(slot) => slot.1 = target,
            None => out.push((kind, target)),
        }
    }
    out.into_iter()
        .map(|(kind, target)| match MOVES.iter().find(|m| **m == kind) {
            Some(moved) => (kind, Arc::new(MergeUndo { kind: moved, inner: target }) as Arc<dyn RecordUndoTarget>),
            None => (kind, target),
        })
        .collect()
}

fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub async fn check_payments_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<MergeCheck, Error> {
    if merge.kind != "contact" {
        return Ok(MergeCheck::default());
    }
    let db = db_of(&ctx)?;
    let counted = sql_one(
        db,
        "SELECT
       (SELECT count(*) FROM payments.card_links l WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.contact_id = $3
           AND l.card_id IS NULL AND l.deleted_at IS NULL AND l.expires_at > now()) AS links,
       (SELECT count(DISTINCT r.document_id) FROM payments.document_recipients r
          JOIN payments.documents d ON d.sub_account_id = r.sub_account_id AND d.account_id = r.account_id AND d.id = r.document_id
         WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.contact_id = $3 AND r.deleted_at IS NULL
           AND d.deleted_at IS NULL AND d.status IN ('draft', 'sent')) AS documents,
       (SELECT count(*) FROM payments.estimates e WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.deleted_at IS NULL AND e.state = 'sent' AND e.withdrawn_at IS NULL
           AND e.recipients @> jsonb_build_array(jsonb_build_object('contactId', $3::text))) AS estimates",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), merge.merged_id.as_str()],
    )
    .await?;
    let count = |k: &str| counted.as_ref().map_or(0, |c| n(c, k));
    let (links, documents, estimates) = (count("links"), count("documents"), count("estimates"));
    let instead = "or keep that Contact instead (swap which Contact stays).";
    let mut blockers: Vec<String> = Vec::new();
    if links > 0 {
        blockers.push(format!(
            "The Contact merged away has {} still waiting for a card, which would be saved for that Contact: merge once the card is saved or the link has expired, {instead}",
            plural(links, "card link", "card links")
        ));
    }
    if documents > 0 {
        blockers.push(format!(
            "The Contact merged away is a recipient of {} not yet completed, and a document's recipients never change: withdraw or finish it first, {instead}",
            plural(documents, "document", "documents")
        ));
    }
    if estimates > 0 {
        blockers.push(format!(
            "The Contact merged away has {} sent and not yet answered, whose link answers as that Contact: merge once it is answered, {instead}",
            plural(estimates, "estimate", "estimates")
        ));
    }
    let mut check = count_moves(&ctx, &place, &merge, &MOVING).await?;
    check.blockers = blockers;
    Ok(check)
}
