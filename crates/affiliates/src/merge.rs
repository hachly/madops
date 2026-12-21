// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::iso_ms;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{MergeCheck, Place, RecordMerge, changed, db_of, find_records, lock_key, lock_records, one, opt_text, rows, standard_values, text};
use madops_base::shared::js::trim;
use serde_json::{Value, json};

use crate::earn::{REFERRAL_KIND, email_hash};
use crate::store::{AFFILIATE_KIND, AffiliateRow, affiliate_state_of, change_affiliate, int, load_affiliate, version_of, with_place, would_loop};
use crate::tools::commissions::{commission_event, commission_saved, load_commissions};

const CONTACT_KIND: &str = "contact";

pub const CONTACT_MERGE_KIND: &str = "affiliate-contact-merge";

#[derive(Clone, Debug)]
struct ReferralRow {
    id: String,
    affiliate_id: String,
    contact_id: Option<String>,
    source: String,
    at: String,
    expires_at: String,
    self_referral: bool,
    version: i64,
}

impl ReferralRow {
    fn of(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            affiliate_id: row.string("affiliate_id"),
            contact_id: row.str("contact_id"),
            source: row.string("source"),
            at: row.string("at"),
            expires_at: row.string("expires_at"),
            self_referral: row.bool("self_referral").unwrap_or(false),
            version: int(&row.value("version")),
        }
    }

    fn state(&self) -> Value {
        json!({
            "affiliateId": self.affiliate_id,
            "contactId": self.contact_id,
            "source": self.source,
            "at": self.at,
            "expiresAt": self.expires_at,
            "selfReferral": self.self_referral,
        })
    }
}

fn ids_of(found: &[Row]) -> Vec<String> {
    found.iter().map(|r| r.string("id")).collect()
}

async fn keep_pointer(ctx: &Ctx, db: &Db, place: &Place, kept_id: &str, merged_id: &str) -> Result<(), Error> {
    let Some(made) = find_records(db, place, &[merged_id.to_owned()], false).await?.get(merged_id).cloned() else { return Ok(()) };
    let values = standard_values(db, place, CONTACT_KIND, &[merged_id.to_owned()], &["email".to_owned()], true).await?;
    let hash = match values.get(merged_id).and_then(|v| v.get("email")) {
        Some(Value::String(email)) if !trim(email).is_empty() => Some(email_hash(email)),
        _ => None,
    };
    let was = one(
        db,
        "SELECT id, kept_id, email_hash, merged_made_at, version::text AS version FROM affiliate_contact_merges WHERE sub_account_id = $1 AND account_id = $2 AND merged_id = $3 FOR UPDATE",
        &with_place(place, vec![text(merged_id)]),
    )
    .await?;
    let saved = one(
        db,
        "INSERT INTO affiliate_contact_merges (sub_account_id, account_id, id, merged_id, kept_id, email_hash, merged_made_at) VALUES ($1, $2, $3, $4, $5, $6, $7)
     ON CONFLICT (sub_account_id, account_id, merged_id) DO UPDATE SET kept_id = EXCLUDED.kept_id, email_hash = EXCLUDED.email_hash, merged_made_at = EXCLUDED.merged_made_at, version = affiliate_contact_merges.version + 1
     RETURNING id, version::text AS version",
        &with_place(place, vec![text(new_id()), text(merged_id), text(kept_id), opt_text(hash.clone()), text(&made.created_at)]),
    )
    .await?
    .ok_or_else(|| Error::other(format!("the merge of {merged_id} kept no pointer")))?;
    let state = |kept_to: &str, h: Option<String>, at: &str| json!({ "mergedId": merged_id, "keptId": kept_to, "emailHash": h, "mergedMadeAt": at });
    let before = was.map(|w| (state(&w.string("kept_id"), w.str("email_hash"), &w.string("merged_made_at")), int(&w.value("version"))));
    let after = state(kept_id, hash, &made.created_at);
    changed(ctx, CONTACT_MERGE_KIND, &saved.string("id"), before.as_ref().map(|(v, n)| (v, *n)), (&after, int(&saved.value("version"))));
    Ok(())
}

pub async fn follow_affiliate_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    if merge.kind != CONTACT_KIND {
        return Ok(());
    }
    let db = db_of(&ctx)?;
    let kept_id = merge.kept_id.as_str();
    let merged_id = merge.merged_id.as_str();
    keep_pointer(&ctx, db, &place, kept_id, merged_id).await?;
    let theirs = rows(
        db,
        "SELECT a.id, a.program_id FROM affiliates a
      WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.contact_id = $3
        AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.id)
      ORDER BY a.id",
        &with_place(&place, vec![text(merged_id)]),
    )
    .await?;
    let their_programs: Vec<String> = theirs.iter().map(|a| a.string("program_id")).collect();
    let their_ids = ids_of(&theirs);
    let kept = if theirs.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT id, program_id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status <> 'removed' AND deleted_at IS NULL AND program_id = ANY ($4::uuid[]) ORDER BY id",
            &with_place(&place, vec![text(kept_id), Param::array(&their_programs)]),
        )
        .await?
    };
    let recruits = if theirs.is_empty() {
        Vec::new()
    } else {
        rows(
            db,
            "SELECT id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND parent_affiliate_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY id",
            &with_place(&place, vec![Param::array(&their_ids)]),
        )
        .await?
    };
    let ids: Vec<String> = theirs.iter().chain(&kept).chain(&recruits).map(|a| a.string("id")).collect::<BTreeSet<_>>().into_iter().collect();
    lock_records(db, &place, &ids).await?;
    let mut locked: IndexMap<String, AffiliateRow> = IndexMap::new();
    for id in &ids {
        if let Some(row) = load_affiliate(db, &place, id, true).await? {
            locked.insert(id.clone(), row);
        }
    }
    for program_id in their_programs.iter().cloned().collect::<BTreeSet<_>>() {
        lock_key(db, &["affiliates.chain", &place.sub_account_id, &program_id]).await?;
    }
    let mut into: IndexMap<String, String> = IndexMap::new();
    for id in &their_ids {
        let Some(row) = locked.get(id) else { continue };
        let keeper = kept.iter().find(|k| k.string("program_id") == row.program_id);
        if let Some(keeper) = keeper {
            if row.status != "removed" && row.deleted_at.is_none() {
                into.insert(row.id.clone(), keeper.string("id"));
            }
        }
    }
    let under = if into.is_empty() {
        Vec::new()
    } else {
        let keys: Vec<String> = into.keys().cloned().collect();
        rows(
            db,
            "SELECT id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND parent_affiliate_id = ANY ($3::uuid[]) AND deleted_at IS NULL ORDER BY id",
            &with_place(&place, vec![Param::array(&keys)]),
        )
        .await?
    };
    for id in ids_of(&under) {
        if locked.contains_key(&id) {
            continue;
        }
        if let Some(row) = load_affiliate(db, &place, &id, true).await? {
            locked.insert(id, row);
        }
    }
    let now = iso_ms(ctx.now());
    let mut order: Vec<AffiliateRow> = locked.values().cloned().collect();
    order.sort_by(|a, b| a.id.cmp(&b.id));
    for row in &order {
        let theirs_too = their_ids.contains(&row.id);
        let parent_affiliate_id = recruiter_of(db, &place, &into, &locked, row).await?;
        if !theirs_too && parent_affiliate_id == row.parent_affiliate_id {
            continue;
        }
        let mut next = affiliate_state_of(row);
        next.parent_affiliate_id = parent_affiliate_id;
        if theirs_too {
            next.contact_id = kept_id.to_owned();
        }
        if into.contains_key(&row.id) {
            next.status = "removed".into();
        }
        change_affiliate(&ctx, db, &place, row, &next, &now).await?;
    }
    let owned: Vec<String> = their_ids.iter().filter(|id| locked.contains_key(*id)).cloned().collect();
    follow_referrals(&ctx, db, &place, kept_id, merged_id, &into, &owned).await?;
    follow_commissions(&ctx, db, &place, kept_id, merged_id, &into).await
}

async fn recruiter_of(db: &Db, place: &Place, into: &IndexMap<String, String>, locked: &IndexMap<String, AffiliateRow>, row: &AffiliateRow) -> Result<Option<String>, Error> {
    let mut parent = row.parent_affiliate_id.clone();
    let mut hop = 0;
    while hop < 10 {
        let Some(current) = parent.clone() else { break };
        let Some(target) = into.get(&current) else { break };
        parent = if *target == row.id { locked.get(&current).and_then(|p| p.parent_affiliate_id.clone()) } else { Some(target.clone()) };
        hop += 1;
    }
    if parent == row.parent_affiliate_id {
        return Ok(parent);
    }
    if parent.as_deref() == Some(row.id.as_str()) {
        return Ok(row.parent_affiliate_id.clone());
    }
    if let Some(p) = &parent {
        if would_loop(db, place, &row.id, p).await? {
            return Ok(row.parent_affiliate_id.clone());
        }
    }
    Ok(parent)
}

async fn follow_referrals(ctx: &Ctx, db: &Db, place: &Place, kept_id: &str, merged_id: &str, into: &IndexMap<String, String>, owned: &[String]) -> Result<(), Error> {
    let keys: Vec<String> = into.keys().cloned().collect();
    let found = rows(
        db,
        "SELECT id, affiliate_id, contact_id, source, at, expires_at, self_referral, version::text AS version FROM affiliate_referrals
      WHERE sub_account_id = $1 AND account_id = $2
        AND (contact_id = $3 OR affiliate_id = ANY ($4::uuid[]) OR (affiliate_id = ANY ($5::uuid[]) AND contact_id = $6 AND NOT self_referral))
      ORDER BY id FOR UPDATE",
        &with_place(place, vec![text(merged_id), Param::array(&keys), Param::array(owned), text(kept_id)]),
    )
    .await?;
    if found.is_empty() {
        return Ok(());
    }
    let found: Vec<ReferralRow> = found.iter().map(ReferralRow::of).collect();
    let target = |r: &ReferralRow| into.get(&r.affiliate_id).cloned().unwrap_or_else(|| r.affiliate_id.clone());
    let affiliates = crate::store::unique(found.iter().map(target));
    let owners: HashMap<String, String> = rows(db, "SELECT id, contact_id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(place, vec![Param::array(&affiliates)]))
        .await?
        .iter()
        .map(|a| (a.string("id"), a.string("contact_id")))
        .collect();
    for r in &found {
        let affiliate_id = target(r);
        let contact_id = if r.contact_id.as_deref() == Some(merged_id) { Some(kept_id.to_owned()) } else { r.contact_id.clone() };
        let self_referral = r.self_referral || contact_id.as_ref().is_some_and(|c| owners.get(&affiliate_id) == Some(c));
        if affiliate_id == r.affiliate_id && contact_id == r.contact_id && self_referral == r.self_referral {
            continue;
        }
        let saved = one(
            db,
            "UPDATE affiliate_referrals SET affiliate_id = $4, contact_id = $5, self_referral = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &with_place(place, vec![text(&r.id), text(&affiliate_id), opt_text(contact_id.clone()), Param::from(self_referral)]),
        )
        .await?;
        let after = ReferralRow { affiliate_id, contact_id, self_referral, ..r.clone() };
        let version = saved.map_or(r.version + 1, |s| int(&s.value("version")));
        changed(ctx, REFERRAL_KIND, &r.id, Some((&r.state(), r.version)), (&after.state(), version));
    }
    Ok(())
}

async fn follow_commissions(ctx: &Ctx, db: &Db, place: &Place, kept_id: &str, merged_id: &str, into: &IndexMap<String, String>) -> Result<(), Error> {
    let keys: Vec<String> = into.keys().cloned().collect();
    let found = rows(
        db,
        "SELECT c.id, c.affiliate_id, c.customer_contact_id,
            EXISTS (SELECT 1 FROM affiliate_payouts p WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payout_id AND p.status = 'pending') AS waiting
       FROM affiliate_commissions c
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND (c.customer_contact_id = $3 OR c.affiliate_id = ANY ($4::uuid[])) ORDER BY c.id FOR UPDATE OF c",
        &with_place(place, vec![text(merged_id), Param::array(&keys)]),
    )
    .await?;
    let moves: Vec<(String, String, Option<String>)> = found
        .iter()
        .filter_map(|c| {
            let was_affiliate = c.string("affiliate_id");
            let was_customer = c.str("customer_contact_id");
            let affiliate_id = if c.bool("waiting").unwrap_or(false) { was_affiliate.clone() } else { into.get(&was_affiliate).cloned().unwrap_or_else(|| was_affiliate.clone()) };
            let customer = if was_customer.as_deref() == Some(merged_id) { Some(kept_id.to_owned()) } else { was_customer.clone() };
            (affiliate_id != was_affiliate || customer != was_customer).then(|| (c.string("id"), affiliate_id, customer))
        })
        .collect();
    if moves.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = moves.iter().map(|m| m.0.clone()).collect();
    let before: HashMap<String, _> = load_commissions(db, place, &ids).await?.into_iter().map(|c| (c.id.clone(), c)).collect();
    for (id, affiliate_id, customer) in &moves {
        db.query(
            "UPDATE affiliate_commissions SET affiliate_id = $4, customer_contact_id = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &with_place(place, vec![text(id), text(affiliate_id), opt_text(customer.clone())]),
        )
        .await?;
    }
    for c in load_commissions(db, place, &ids).await? {
        commission_saved(ctx, &c, before.get(&c.id));
    }
    Ok(())
}

pub async fn check_affiliate_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<MergeCheck, Error> {
    if merge.kind != CONTACT_KIND {
        return Ok(MergeCheck::default());
    }
    let found = one(
        db_of(&ctx)?,
        "WITH theirs AS (
       SELECT a.id, a.program_id, a.status, a.deleted_at FROM affiliates a
        WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.contact_id = $3
          AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.id)
     ), closing AS (
       SELECT t.id FROM theirs t
        WHERE t.status <> 'removed' AND t.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM affiliates k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.contact_id = $4 AND k.status <> 'removed' AND k.deleted_at IS NULL AND k.program_id = t.program_id)
     )
     SELECT (SELECT count(*) FROM theirs) AS affiliates,
            (SELECT count(*) FROM affiliate_referrals r
              WHERE r.sub_account_id = $1 AND r.account_id = $2
                AND (r.contact_id = $3 OR r.affiliate_id IN (SELECT id FROM closing)
                     OR (r.affiliate_id IN (SELECT id FROM theirs) AND r.contact_id = $4 AND NOT r.self_referral))) AS referrals,
            (SELECT count(*) FROM affiliate_commissions c
              WHERE c.sub_account_id = $1 AND c.account_id = $2
                AND (c.customer_contact_id = $3
                     OR (c.affiliate_id IN (SELECT id FROM closing)
                         AND NOT EXISTS (SELECT 1 FROM affiliate_payouts p WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payout_id AND p.status = 'pending')))) AS commissions",
        &with_place(&place, vec![text(&merge.merged_id), text(&merge.kept_id)]),
    )
    .await?;
    let count = |k: &str| found.as_ref().map_or(0, |f| int(&f.value(k)));
    let mut moves = IndexMap::new();
    moves.insert("affiliates".to_owned(), count("affiliates"));
    moves.insert("referrals".to_owned(), count("referrals"));
    moves.insert("commissions".to_owned(), count("commissions"));
    Ok(MergeCheck { moves, ..MergeCheck::default() })
}

fn field<'a>(state: &'a Value, key: &str) -> Option<&'a Value> {
    state.as_object().and_then(|o| o.get(key))
}

fn text_field(state: &Value, key: &str) -> Option<String> {
    field(state, key).and_then(Value::as_str).map(str::to_owned)
}

pub struct ContactMergeUndo;

#[async_trait]
impl RecordUndoTarget for ContactMergeUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "affiliate_contact_merges", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(kept_to) = text_field(state, "keptId") else {
            let gone = one(db, "DELETE FROM affiliate_contact_merges WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", &with_place(place, vec![text(record_id)])).await?;
            return Ok(Restored { version: gone.map_or(0, |g| int(&g.value("version"))) + 1, ..Restored::default() });
        };
        let merged_id = text_field(state, "mergedId").ok_or_else(|| Error::other(format!("contact merge {record_id}: its line names no merged Contact")))?;
        let saved = one(
            db,
            "INSERT INTO affiliate_contact_merges (sub_account_id, account_id, id, merged_id, kept_id, email_hash, merged_made_at) VALUES ($1, $2, $3, $4, $5, $6, $7)
           ON CONFLICT (sub_account_id, account_id, merged_id) DO UPDATE SET kept_id = EXCLUDED.kept_id, email_hash = EXCLUDED.email_hash, merged_made_at = EXCLUDED.merged_made_at, version = affiliate_contact_merges.version + 1
           RETURNING version::text AS version",
            &with_place(place, vec![text(record_id), text(merged_id), text(kept_to), opt_text(text_field(state, "emailHash")), opt_text(text_field(state, "mergedMadeAt"))]),
        )
        .await?;
        Ok(Restored { version: saved.map_or(1, |s| int(&s.value("version"))), ..Restored::default() })
    }
}

pub struct ReferralUndo;

#[async_trait]
impl RecordUndoTarget for ReferralUndo {
    fn after(&self) -> Vec<String> {
        vec![AFFILIATE_KIND.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "affiliate_referrals", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let affiliate_id = text_field(state, "affiliateId").ok_or_else(|| Error::other(format!("referral {record_id}: a referral is never unmade by undo")))?;
        let saved = one(
            db,
            "UPDATE affiliate_referrals SET affiliate_id = $4, contact_id = $5, self_referral = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &with_place(place, vec![text(record_id), text(affiliate_id), opt_text(text_field(state, "contactId")), Param::from(field(state, "selfReferral") == Some(&Value::Bool(true)))]),
        )
        .await?
        .ok_or_else(|| Error::other(format!("referral {record_id} is gone")))?;
        Ok(Restored { version: int(&saved.value("version")), ..Restored::default() })
    }
}

pub struct CommissionUndo;

#[async_trait]
impl RecordUndoTarget for CommissionUndo {
    fn after(&self) -> Vec<String> {
        vec![AFFILIATE_KIND.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "affiliate_commissions", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let affiliate_id = text_field(state, "affiliateId").ok_or_else(|| Error::other(format!("commission {record_id}: a commission is never unmade by undo")))?;
        let saved = one(
            db,
            "UPDATE affiliate_commissions SET affiliate_id = $4, customer_contact_id = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            &with_place(place, vec![text(record_id), text(affiliate_id), opt_text(text_field(state, "customerContactId"))]),
        )
        .await?
        .ok_or_else(|| Error::other(format!("commission {record_id} is gone")))?;
        Ok(Restored { version: int(&saved.value("version")), ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        for c in load_commissions(db_of(ctx)?, place, &ids).await? {
            commission_event(ctx, &c, false);
        }
        Ok(())
    }
}
