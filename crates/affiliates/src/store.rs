// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{
    LoadFields, NewLink, Place, RecordUndoTarget, Restored, SaveOptions, SharedState, StateChange, UndoLine, add_links, bump_versions, changed, default_owner, find_records, hold_records,
    json_object, link_snapshot, load_fields, lock_records, one, opt_text, restore_state, row_snapshot, rows, save_states, standard_link_label, state_of, text,
};
use serde_json::{Map, Value, json};

use crate::deps::Deps;

pub const MODULE: &str = "marketing";
pub const PROGRAM_KIND: &str = "affiliate-program";
pub const AFFILIATE_KIND: &str = "affiliate";
pub const COMMISSION_KIND: &str = "affiliate-commission";
pub const PAYOUT_KIND: &str = "affiliate-payout";

pub const REF_PATH: &str = "/ref/";
pub const JOIN_PATH: &str = "/join/";

pub const REF_TOKEN_KIND: &str = "affiliates.ref";
pub const AFFILIATE_ENROLLED: &str = "affiliates.affiliate.enrolled";
pub const LINK_READY: &str = "affiliates.link.ready";

pub fn place_params(place: &Place) -> [Param; 2] {
    [text(&place.sub_account_id), text(&place.account_id)]
}

pub fn with_place(place: &Place, more: Vec<Param>) -> Vec<Param> {
    let mut out = place_params(place).to_vec();
    out.extend(more);
    out
}

pub fn str_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub fn num(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => madops_base::shared::js::number(s),
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        _ => f64::NAN,
    }
}

pub fn int(value: &Value) -> i64 {
    let n = num(value);
    if n.is_finite() { n as i64 } else { 0 }
}

pub fn js_round(x: f64) -> f64 {
    let r = x.round();
    if r - x == -0.5 { r + 1.0 } else { r }
}

pub fn number_value(x: f64) -> Value {
    madops_base::z::number_value(x)
}

pub fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgramState {
    pub name: String,
    pub product_ids: Vec<String>,
    pub offer_ids: Vec<String>,
    pub commission: Value,
    pub duration: Value,
    pub referral_window_days: i64,
    pub landing_url: Option<String>,
    pub waiting_days: i64,
    pub levels: Value,
    pub rate_steps: Value,
    pub deleted_at: Option<String>,
}

impl ProgramState {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "productIds": self.product_ids,
            "offerIds": self.offer_ids,
            "commission": self.commission,
            "duration": self.duration,
            "referralWindowDays": self.referral_window_days,
            "landingUrl": self.landing_url,
            "waitingDays": self.waiting_days,
            "levels": self.levels,
            "rateSteps": self.rate_steps,
            "deletedAt": self.deleted_at,
        })
    }

    pub fn from_json(value: &Value) -> Self {
        let get = |k: &str| value.get(k).cloned().unwrap_or(Value::Null);
        Self {
            name: get("name").as_str().unwrap_or("").to_owned(),
            product_ids: strings(&get("productIds")),
            offer_ids: strings(&get("offerIds")),
            commission: get("commission"),
            duration: get("duration"),
            referral_window_days: int(&get("referralWindowDays")),
            landing_url: str_of(&get("landingUrl")),
            waiting_days: int(&get("waitingDays")),
            levels: get("levels"),
            rate_steps: get("rateSteps"),
            deleted_at: str_of(&get("deletedAt")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgramRow {
    pub id: String,
    pub name: String,
    pub product_ids: Vec<String>,
    pub offer_ids: Vec<String>,
    pub commission: Value,
    pub duration: Value,
    pub referral_window_days: i64,
    pub landing_url: Option<String>,
    pub waiting_days: i64,
    pub levels: Value,
    pub rate_steps: Value,
    pub version: String,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl ProgramRow {
    pub fn of(row: &Row) -> Self {
        Self::of_json(&row.to_json())
    }

    pub fn of_json(raw: &Value) -> Self {
        let get = |k: &str| raw.get(k).cloned().unwrap_or(Value::Null);
        Self {
            id: get("id").as_str().unwrap_or("").to_owned(),
            name: get("name").as_str().unwrap_or("").to_owned(),
            product_ids: strings(&get("product_ids")),
            offer_ids: strings(&get("offer_ids")),
            commission: get("commission"),
            duration: get("duration"),
            referral_window_days: int(&get("referral_window_days")),
            landing_url: str_of(&get("landing_url")),
            waiting_days: int(&get("waiting_days")),
            levels: if get("levels").is_null() { json!([]) } else { get("levels") },
            rate_steps: if get("rate_steps").is_null() { json!([]) } else { get("rate_steps") },
            version: match get("version") {
                Value::String(s) => s,
                Value::Null => String::new(),
                other => other.to_string(),
            },
            created_at: str_of(&get("created_at")).unwrap_or_default(),
            deleted_at: str_of(&get("deleted_at")),
        }
    }

    pub fn version(&self) -> i64 {
        int(&Value::String(self.version.clone()))
    }

    pub fn commission_type(&self) -> &str {
        self.commission.get("type").and_then(Value::as_str).unwrap_or("")
    }

    pub fn commission_per(&self) -> &str {
        self.commission.get("per").and_then(Value::as_str).unwrap_or("")
    }

    pub fn commission_currency(&self) -> String {
        self.commission.get("currency").and_then(Value::as_str).unwrap_or("").to_owned()
    }

    pub fn duration_kind(&self) -> &str {
        self.duration.get("kind").and_then(Value::as_str).unwrap_or("")
    }

    pub fn levels(&self) -> Vec<Value> {
        self.levels.as_array().cloned().unwrap_or_default()
    }

    pub fn rate_steps(&self) -> Vec<Value> {
        self.rate_steps.as_array().cloned().unwrap_or_default()
    }
}

const PROGRAM: &str = "SELECT id, name, product_ids, offer_ids, commission, duration, referral_window_days, landing_url, waiting_days, levels, rate_steps, version::text AS version, created_at, deleted_at FROM affiliate_programs";

pub async fn load_program(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<ProgramRow>, Error> {
    let sql = format!("{PROGRAM} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &with_place(place, vec![text(id)])).await?.map(|r| ProgramRow::of(&r)))
}

pub async fn list_programs(db: &Db, place: &Place) -> Result<Vec<ProgramRow>, Error> {
    let sql = format!("{PROGRAM} WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 500");
    Ok(rows(db, &sql, &place_params(place)).await?.iter().map(ProgramRow::of).collect())
}

pub fn program_state_of(row: &ProgramRow) -> ProgramState {
    ProgramState {
        name: row.name.clone(),
        product_ids: row.product_ids.clone(),
        offer_ids: row.offer_ids.clone(),
        commission: row.commission.clone(),
        duration: row.duration.clone(),
        referral_window_days: row.referral_window_days,
        landing_url: row.landing_url.clone(),
        waiting_days: row.waiting_days,
        levels: row.levels.clone(),
        rate_steps: row.rate_steps.clone(),
        deleted_at: row.deleted_at.clone(),
    }
}

pub async fn insert_program(db: &Db, place: &Place, id: &str, s: &ProgramState, now: &str) -> Result<ProgramRow, Error> {
    db.query(
        "INSERT INTO affiliate_programs (sub_account_id, account_id, id, name, product_ids, offer_ids, commission, duration, referral_window_days, landing_url, waiting_days, levels, rate_steps, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14)",
        &with_place(
            place,
            vec![
                text(id),
                text(&s.name),
                Param::array(&s.product_ids),
                Param::array(&s.offer_ids),
                Param::json(&s.commission),
                Param::json(&s.duration),
                Param::from(s.referral_window_days),
                opt_text(s.landing_url.clone()),
                Param::from(s.waiting_days),
                Param::json(&s.levels),
                Param::json(&s.rate_steps),
                text(now),
            ],
        ),
    )
    .await?;
    load_program(db, place, id, false).await?.ok_or_else(|| Error::other(format!("program {id} vanished as it was made")))
}

pub async fn save_program(db: &Db, place: &Place, id: &str, s: &ProgramState, now: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE affiliate_programs SET name = $4, product_ids = $5, offer_ids = $6, commission = $7, duration = $8, referral_window_days = $9, landing_url = $10, waiting_days = $11,
       levels = $12, rate_steps = $13, deleted_at = $14, updated_at = greatest($15::timestamptz, updated_at + interval '1 millisecond'), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        &with_place(
            place,
            vec![
                text(id),
                text(&s.name),
                Param::array(&s.product_ids),
                Param::array(&s.offer_ids),
                Param::json(&s.commission),
                Param::json(&s.duration),
                Param::from(s.referral_window_days),
                opt_text(s.landing_url.clone()),
                Param::from(s.waiting_days),
                Param::json(&s.levels),
                Param::json(&s.rate_steps),
                opt_text(s.deleted_at.clone()),
                text(now),
            ],
        ),
    )
    .await?;
    let row = row.ok_or_else(|| Error::other(format!("program {id} vanished during the call")))?;
    Ok(int(&row.value("version")))
}

pub async fn change_program(ctx: &Ctx, db: &Db, place: &Place, row: &ProgramRow, next: &ProgramState, now: &str) -> Result<(), Error> {
    let version = save_program(db, place, &row.id, next, now).await?;
    changed(ctx, PROGRAM_KIND, &row.id, Some((&program_state_of(row).to_json(), row.version())), (&next.to_json(), version));
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct AffiliateState {
    pub program_id: String,
    pub contact_id: String,
    pub coupon: Option<String>,
    pub parent_affiliate_id: Option<String>,
    pub status: String,
    pub payout_email: Option<String>,
}

impl AffiliateState {
    pub fn to_json(&self) -> Value {
        json!({
            "programId": self.program_id,
            "contactId": self.contact_id,
            "coupon": self.coupon,
            "parentAffiliateId": self.parent_affiliate_id,
            "status": self.status,
            "payoutEmail": self.payout_email,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AffiliateRow {
    pub id: String,
    pub program_id: String,
    pub contact_id: String,
    pub ref_token: String,
    pub coupon: Option<String>,
    pub parent_affiliate_id: Option<String>,
    pub status: String,
    pub payout_email: Option<String>,
    pub version: String,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl AffiliateRow {
    pub fn of(row: &Row) -> Self {
        Self::of_json(&row.to_json())
    }

    pub fn of_json(raw: &Value) -> Self {
        let get = |k: &str| raw.get(k).cloned().unwrap_or(Value::Null);
        Self {
            id: str_of(&get("id")).unwrap_or_default(),
            program_id: str_of(&get("program_id")).unwrap_or_default(),
            contact_id: str_of(&get("contact_id")).unwrap_or_default(),
            ref_token: str_of(&get("ref_token")).unwrap_or_default(),
            coupon: str_of(&get("coupon")),
            parent_affiliate_id: str_of(&get("parent_affiliate_id")),
            status: str_of(&get("status")).unwrap_or_default(),
            payout_email: str_of(&get("payout_email")),
            version: match get("version") {
                Value::String(s) => s,
                Value::Null => String::new(),
                other => other.to_string(),
            },
            created_at: str_of(&get("created_at")).unwrap_or_default(),
            deleted_at: str_of(&get("deleted_at")),
        }
    }

    pub fn version(&self) -> i64 {
        int(&Value::String(self.version.clone()))
    }
}

pub const AFFILIATE: &str = "SELECT a.id, a.program_id, a.contact_id, a.ref_token, a.coupon, a.parent_affiliate_id, a.status, a.payout_email, r.version::text AS version, a.created_at, a.deleted_at
  FROM affiliates a JOIN records r ON r.sub_account_id = a.sub_account_id AND r.account_id = a.account_id AND r.id = a.id";

pub async fn load_affiliate(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<AffiliateRow>, Error> {
    if lock {
        lock_records(db, place, &[id.to_owned()]).await?;
    }
    let sql = format!("{AFFILIATE} WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.id = $3 {}", if lock { "FOR UPDATE OF a" } else { "" });
    Ok(one(db, &sql, &with_place(place, vec![text(id)])).await?.map(|r| AffiliateRow::of(&r)))
}

pub async fn affiliate_by_token(db: &Db, place: &Place, token: &str) -> Result<Option<AffiliateRow>, Error> {
    let sql = format!("{AFFILIATE} WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.ref_token = $3 AND a.deleted_at IS NULL");
    Ok(one(db, &sql, &with_place(place, vec![text(token)])).await?.map(|r| AffiliateRow::of(&r)))
}

#[derive(Default)]
pub struct AffiliateFilter<'a> {
    pub program_id: Option<&'a str>,
    pub contact_id: Option<&'a str>,
    pub ids: Option<&'a [String]>,
}

pub async fn list_affiliates(db: &Db, place: &Place, filter: AffiliateFilter<'_>) -> Result<Vec<AffiliateRow>, Error> {
    let sql = format!(
        "{AFFILIATE} WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.deleted_at IS NULL AND ($3::uuid IS NULL OR a.program_id = $3) AND ($4::uuid IS NULL OR a.contact_id = $4) AND ($5::uuid[] IS NULL OR a.id = ANY ($5::uuid[]))
     ORDER BY a.created_at DESC, a.id DESC LIMIT 1000"
    );
    let ids = match filter.ids {
        Some(ids) => Param::array(ids),
        None => Param::Null,
    };
    let found = rows(db, &sql, &with_place(place, vec![opt_text(filter.program_id), opt_text(filter.contact_id), ids])).await?;
    Ok(found.iter().map(AffiliateRow::of).collect())
}

#[derive(Default)]
pub struct Take<'a> {
    pub contacts: &'a [String],
    pub affiliates: &'a [String],
    pub changes: &'a [String],
}

pub async fn take_referenced(db: &Db, place: &Place, take: Take<'_>) -> Result<(), Error> {
    let steps: [(&str, &[String]); 2] = [("contact", take.contacts), (AFFILIATE_KIND, take.affiliates)];
    let all: Vec<String> = steps.iter().flat_map(|(_, ids)| ids.iter().cloned()).collect();
    let kinds = find_records(db, place, &all, false).await?;
    for (kind, ids) in steps {
        let step: Vec<String> = ids.iter().filter(|id| kinds.get(*id).is_some_and(|r| r.kind == kind)).cloned().collect();
        if step.is_empty() {
            continue;
        }
        if step.iter().any(|id| take.changes.contains(id)) {
            lock_records(db, place, &step).await?;
        } else {
            hold_records(db, place, &step).await?;
        }
    }
    Ok(())
}

pub async fn kept_contact(db: &Db, place: &Place, merged_id: &str) -> Result<Option<String>, Error> {
    let kept = one(
        db,
        "SELECT r.id FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = public.contact_kept($1, $2, $3) AND r.id <> $3 AND r.kind = 'contact' AND r.deleted_at IS NULL",
        &with_place(place, vec![text(merged_id)]),
    )
    .await?;
    Ok(kept.map(|r| r.string("id")))
}

pub async fn merged_with_email(db: &Db, place: &Place, hash: &str, since: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT merged_id FROM affiliate_contact_merges WHERE sub_account_id = $1 AND account_id = $2 AND email_hash = $3 AND merged_made_at >= $4 ORDER BY merged_made_at DESC, merged_id",
        &with_place(place, vec![text(hash), text(since)]),
    )
    .await?;
    Ok(found.iter().map(|r| r.string("merged_id")).collect())
}

pub async fn hold_undo_programs(db: Db, place: Place, lines: Vec<UndoLine>) -> Result<(), Error> {
    let mut ids: Vec<String> = Vec::new();
    let add = |ids: &mut Vec<String>, id: String| {
        if !ids.contains(&id) {
            ids.push(id);
        }
    };
    let mut affiliate_ids: Vec<String> = Vec::new();
    for line in &lines {
        if line.record_kind == PROGRAM_KIND {
            add(&mut ids, line.record_id.clone());
        }
        if line.record_kind != AFFILIATE_KIND {
            continue;
        }
        affiliate_ids.push(line.record_id.clone());
        for state in [&line.before, &line.after] {
            if let Some(Value::String(program_id)) = state.as_object().and_then(|o| o.get("programId")) {
                add(&mut ids, program_id.clone());
            }
        }
    }
    if !affiliate_ids.is_empty() {
        let found = rows(&db, "SELECT DISTINCT program_id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(&place, vec![Param::array(&affiliate_ids)])).await?;
        for r in found {
            add(&mut ids, r.string("program_id"));
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let lowered: Vec<String> = ids.iter().map(|i| madops_base::shared::js::to_lower(i)).collect();
    rows(&db, "SELECT id FROM affiliate_programs WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id FOR UPDATE", &with_place(&place, vec![Param::array(&lowered)])).await?;
    Ok(())
}

pub fn affiliate_state_of(row: &AffiliateRow) -> AffiliateState {
    AffiliateState {
        program_id: row.program_id.clone(),
        contact_id: row.contact_id.clone(),
        coupon: row.coupon.clone(),
        parent_affiliate_id: row.parent_affiliate_id.clone(),
        status: row.status.clone(),
        payout_email: row.payout_email.clone(),
    }
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 18];
    rand::fill(&mut bytes[..]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub async fn add_affiliate(ctx: &Ctx, db: &Db, place: &Place, id: &str, s: &AffiliateState, token: &str, now: &str) -> Result<AffiliateRow, Error> {
    let before = one(db, "SELECT id FROM affiliates WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 LIMIT 1", &with_place(place, vec![text(&s.contact_id)])).await?;
    db.query(&format!("INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, '{AFFILIATE_KIND}', $3)"), &with_place(place, vec![text(id)])).await?;
    db.query(
        "INSERT INTO affiliates (sub_account_id, account_id, id, program_id, contact_id, ref_token, coupon, parent_affiliate_id, status, payout_email, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)",
        &with_place(
            place,
            vec![
                text(id),
                text(&s.program_id),
                text(&s.contact_id),
                text(token),
                opt_text(s.coupon.clone()),
                opt_text(s.parent_affiliate_id.clone()),
                text(&s.status),
                opt_text(s.payout_email.clone()),
                text(now),
            ],
        ),
    )
    .await?;
    db.query(&format!("INSERT INTO record_state (sub_account_id, account_id, record_id, kind) VALUES ($1, $2, $3, '{AFFILIATE_KIND}')"), &with_place(place, vec![text(id)])).await?;
    let shared = SharedState { owner_id: default_owner(ctx), follower_ids: Vec::new(), tag_ids: Vec::new(), fields: Map::new(), deleted_at: None };
    let mut version = 1;
    if shared.owner_id.is_some() {
        let record = find_records(db, place, &[id.to_owned()], true).await?.get(id).cloned().ok_or_else(|| Error::other(format!("affiliate {id} has no identity row")))?;
        let defs = load_fields(db, place, Some(AFFILIATE_KIND), LoadFields::default()).await?;
        let defs_of = move |_: String| {
            let defs = defs.clone();
            Box::pin(async move { Ok(defs) }) as madops_base::tool::BoxFuture<Result<Vec<madops_base::record::FieldDef>, Error>>
        };
        let lines = save_states(db, place, &[StateChange { record, next: shared.clone() }], &defs_of, SaveOptions::default()).await?;
        if let Some(line) = lines.first() {
            version = line.version_after;
        }
    }
    let mut snapshot = json_object(&s.to_json());
    if let Value::Object(shared) = state_of(&shared).to_json() {
        snapshot.extend(shared);
    }
    ctx.activity.change(ChangeLine::new(AFFILIATE_KIND, id, None, Some(row_snapshot("public.affiliates", &snapshot)), None, version));
    let label = standard_link_label(ctx, db, place, "Affiliate", "Contact", AFFILIATE_KIND, "contact").await?;
    let (from_id, to_id) = if label.from_kind == AFFILIATE_KIND { (id.to_owned(), s.contact_id.clone()) } else { (s.contact_id.clone(), id.to_owned()) };
    for link in add_links(db, place, &[NewLink { from_id, to_id, label_id: label.id.clone() }]).await? {
        changed(ctx, "link", &link.id, None, (&link_snapshot(&link), link.version));
    }
    let made = load_affiliate(db, place, id, false).await?.ok_or_else(|| Error::other(format!("affiliate {id} vanished as they were made")))?;
    let mut event = BusinessEventInput::new(
        AFFILIATE_ENROLLED,
        json_object(&json!({ "affiliateId": id, "contactId": s.contact_id, "programId": s.program_id, "first": before.is_none() })),
    );
    event.record_kind = Some("contact".into());
    event.record_id = Some(s.contact_id.clone());
    ctx.activity.event(event);
    let mut ready = BusinessEventInput::new(LINK_READY, json_object(&json!({ "affiliateId": id })));
    ready.record_kind = Some(AFFILIATE_KIND.into());
    ready.record_id = Some(id.to_owned());
    ctx.activity.event(ready);
    Ok(made)
}

async fn write_affiliate(db: &Db, place: &Place, id: &str, s: &Map<String, Value>, now: &str) -> Result<(), Error> {
    let get = |k: &str| Param::from(s.get(k).cloned().unwrap_or(Value::Null));
    let row = one(
        db,
        "UPDATE affiliates SET contact_id = $9, coupon = $4, parent_affiliate_id = $5, status = $6, payout_email = $7, updated_at = greatest($8::timestamptz, updated_at + interval '1 millisecond')
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id",
        &with_place(place, vec![text(id), get("coupon"), get("parentAffiliateId"), get("status"), get("payoutEmail"), text(now), get("contactId")]),
    )
    .await?;
    if row.is_none() {
        return Err(Error::other(format!("affiliate {id} vanished during the call")));
    }
    Ok(())
}

pub async fn change_affiliate(ctx: &Ctx, db: &Db, place: &Place, row: &AffiliateRow, next: &AffiliateState, now: &str) -> Result<(), Error> {
    write_affiliate(db, place, &row.id, &json_object(&next.to_json()), now).await?;
    let version = bump_versions(db, place, std::slice::from_ref(&row.id)).await?.get(&row.id).copied().ok_or_else(|| Error::other(format!("affiliate {} has no identity row", row.id)))?;
    changed(ctx, AFFILIATE_KIND, &row.id, Some((&affiliate_state_of(row).to_json(), row.version())), (&next.to_json(), version));
    Ok(())
}

pub async fn would_loop(db: &Db, place: &Place, child_id: &str, parent_id: &str) -> Result<bool, Error> {
    let row = one(
        db,
        "WITH RECURSIVE up(id, depth) AS (
       SELECT $3::uuid, 0
       UNION ALL
       SELECT a.parent_affiliate_id, up.depth + 1 FROM affiliates a JOIN up ON a.id = up.id
        WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.parent_affiliate_id IS NOT NULL AND up.depth < 100
     ) SELECT EXISTS (SELECT 1 FROM up WHERE id = $4::uuid) AS loops",
        &with_place(place, vec![text(parent_id), text(child_id)]),
    )
    .await?;
    Ok(row.and_then(|r| r.bool("loops")).unwrap_or(false))
}

pub async fn version_of(db: &Db, table: &str, place: &Place, id: &str) -> Result<Option<i64>, Error> {
    let row = one(db, &format!("SELECT version::text AS version FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"), &with_place(place, vec![text(id)])).await?;
    Ok(row.map(|r| int(&r.value("version"))))
}

pub struct ProgramUndo(pub Arc<Deps>);

#[async_trait]
impl RecordUndoTarget for ProgramUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        version_of(db, "affiliate_programs", place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let at = iso_ms(self.0.now());
        let current = load_program(db, place, record_id, true).await?.ok_or_else(|| Error::other(format!("program {record_id} is gone")))?;
        let next = if state.is_null() {
            ProgramState { deleted_at: Some(current.deleted_at.clone().unwrap_or_else(|| at.clone())), ..program_state_of(&current) }
        } else {
            ProgramState::from_json(state)
        };
        Ok(Restored { version: save_program(db, place, record_id, &next, &at).await?, ..Restored::default() })
    }
}

pub struct AffiliateUndo(pub Arc<Deps>);

#[async_trait]
impl RecordUndoTarget for AffiliateUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()]).await?.get(record_id).copied())
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let record = find_records(db, place, &[record_id.to_owned()], true).await?.get(record_id).cloned();
        let current = load_affiliate(db, place, record_id, true).await?;
        let (Some(record), Some(current)) = (record, current) else { return Err(Error::other(format!("affiliate {record_id} is gone"))) };
        let at = iso_ms(self.0.now());
        if state.is_null() {
            let earned = one(db, "SELECT count(*)::int AS n FROM affiliate_commissions WHERE sub_account_id = $1 AND account_id = $2 AND affiliate_id = $3", &with_place(place, vec![text(record_id)])).await?;
            let removed = AffiliateState { status: "removed".into(), ..affiliate_state_of(&current) };
            write_affiliate(db, place, record_id, &json_object(&removed.to_json()), &at).await?;
            let deleted_at = if earned.and_then(|r| r.i64("n")).unwrap_or(0) > 0 {
                record.deleted_at.clone()
            } else {
                match &record.deleted_at {
                    Some(d) => Some(d.clone()),
                    None => Some(iso_ms(madops_base::db::database_now(db).await?)),
                }
            };
            let next = SharedState { deleted_at, ..state_of(&record.shared()) };
            return Ok(Restored { version: restore_state(db, place, &record, &next).await?, ..Restored::default() });
        }
        let snapshot = json_object(state);
        let own: Map<String, Value> = snapshot.iter().filter(|(k, _)| !matches!(k.as_str(), "ownerId" | "followerIds" | "tagIds" | "fields" | "deletedAt")).map(|(k, v)| (k.clone(), v.clone())).collect();
        write_affiliate(db, place, record_id, &own, &at).await?;
        let shared = SharedState {
            owner_id: match snapshot.get("ownerId") {
                None => record.owner_id.clone(),
                Some(v) => str_of(v),
            },
            follower_ids: match snapshot.get("followerIds") {
                None | Some(Value::Null) => record.follower_ids.clone(),
                Some(v) => strings(v),
            },
            tag_ids: match snapshot.get("tagIds") {
                None | Some(Value::Null) => record.tag_ids.clone(),
                Some(v) => strings(v),
            },
            fields: match snapshot.get("fields") {
                None | Some(Value::Null) => record.fields.clone(),
                Some(v) => json_object(v),
            },
            deleted_at: match snapshot.get("deletedAt") {
                None => record.deleted_at.clone(),
                Some(v) => str_of(v),
            },
        };
        Ok(Restored { version: restore_state(db, place, &record, &shared).await?, ..Restored::default() })
    }
}

pub fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
}
