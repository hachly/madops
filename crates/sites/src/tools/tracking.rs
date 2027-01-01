// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::crypto::hmac_sha256;
use madops_base::ids::new_id;
use madops_base::shared::js;
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, event_job_input, remove_public_token};
use madops_base::record::access::may_do;
use madops_base::record::asked::unseen_ids;
use madops_base::record::contact_answers::{ADDRESS_TARGET, contact_values};
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::hooks::{RecordMerge, TimelineEntry, TimelineSubject, seen_ids};
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored, find_records, take_records};
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, changed, db_of, forbidden, invalid, not_found, one, place_of, record_tool, rows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, VisitorEntry, WhenPaused, handler};
use madops_base::z::{self, Issue, Schema};
use madops_base::{Module, params};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::deps::{deps, now_iso};
use crate::format::Problem;
use crate::forms::store::{FormRow, load_form, mapping_of};
use crate::save::refuse;
use crate::split_tests::split_version_for;
use crate::store::MODULE;
use crate::tools::consent_banner::{choice_of, connects_from, site_token, visitor_entry};
use crate::forms::definition::fields_of;
use crate::tools::forms::{FORM_TOKEN, mappable};
use crate::tools::submit::{Finished, Fitted, arrival, call_ok, fit_contact, save_finished};
use crate::visitors::consent::{Banner, MODES, REGIONS, banner_of, may_track, region_of, tracking_banner_of};
use crate::visitors::limits::{IDENTIFY_ADDRESS, count_tracking, identify_address, tracking_limits};
use crate::visitors::opt_in::{SubmissionVisitor, page_place_of, submission_visit, touch_of};
use crate::visitors::place::{campaign_of, campaign_page, click_in, in_networks, page_only, source_of, visitor_place};
use crate::visitors::site::{DeviceContact, TRACKING_PREFIX, TRACKING_TOKEN, Where, contact_of_device, device_hash, join_device, last_click, submission_source, where_is};
use madops_base::ids::unique;

pub const TRACKING_KIND: &str = "sites-tracking";
pub const CAPTURED_KIND: &str = "sites-captured-form";
const VISIT_GAP_MS: i64 = 30 * 60_000;
const REFERRAL_RECORD: &str = "affiliates.referrals.record";
pub const PAGE_VIEWED: &str = "sites.page.viewed";
pub const PRODUCT_VIEWED: &str = "sites.product.viewed";
pub const CART_ADDED: &str = "sites.cart.added";
pub const VIEW_ENTRY: &str = "page-view";
pub const TRACKED_EVENT: &str = "sites.tracking.event";
pub const COUNTED_EVENT: &str = "sites.tracking.event-counted";
pub const IDENTIFIED: &str = "sites.tracking.identified";
pub const KEY_ROTATED: &str = "sites.tracking.key-rotated";
pub const SECRET_ROTATED: &str = "sites.tracking.secret-rotated";
pub const DEVICE_KIND: &str = "sites-device-contact";
const WAITING_DUE: &str = "sites.tracking.waiting-due";
const WAITING_KEPT_MS: i64 = 90 * 86_400_000;
const MOST_WAITING: i64 = 5_000;
const MOST_WAITING_OF_FORM: i64 = 500;
const MOST_WAITING_OF_CLIENT: i64 = 50;
const MOST_WAITING_BYTES: usize = 20_000;
const MOST_CAPTURED_FORMS: i64 = 500;

const TRACK_STUB: &str = "window.pst=window.pst||(function(q,m){['track','identify','consent'].forEach(function(n){m[n]=function(){q.push([n,[].slice.call(arguments)])}});m.q=q;return m})([],{});";
const SECRET_PREFIX: &str = "trksec_";

pub fn identify_secret(key: &[u8], sub_account_id: &str, generation: i64) -> String {
    format!("{SECRET_PREFIX}{}", URL_SAFE_NO_PAD.encode(hmac_sha256(key, format!("sites.tracking.identify:{sub_account_id}:{generation}").as_bytes())))
}

pub fn signed_value(email: Option<&str>, phone: Option<&str>) -> String {
    let email = email.map(js::trim).unwrap_or("");
    if email.is_empty() { phone.map(js::trim).unwrap_or("").to_owned() } else { js::to_lower(email) }
}

static HEX64: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("hex"));

fn signature_holds(secret: &str, value: &str, signature: &str) -> bool {
    let given = js::to_lower(js::trim(signature));
    if !HEX64.is_match(&given) {
        return false;
    }
    let expected = hmac_sha256(secret.as_bytes(), value.as_bytes());
    let bytes: Vec<u8> = (0..32).filter_map(|i| u8::from_str_radix(&given[i * 2..i * 2 + 2], 16).ok()).collect();
    bytes.len() == expected.len() && bytes.iter().zip(&expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

const PROPERTY_KEY: &str = r"^[A-Za-z0-9_][A-Za-z0-9 _-]{0,49}$";
const RESERVED_KEYS: [&str; 6] = ["__proto__", "constructor", "prototype", "hasOwnProperty", "toString", "valueOf"];
pub const MOST_PROPERTIES: usize = 25;
pub const PROPERTIES_BYTES: usize = 3_000;

fn event_name() -> Schema {
    z::string().trim().min(1).max(100).refine(|v| !v.as_str().unwrap_or("").chars().any(|c| (c as u32) < 32 || c as u32 == 127), "An event name is one line of plain text.")
}

fn property_key() -> Schema {
    z::string()
        .regex(PROPERTY_KEY, Some("A property name is at most 50 letters, digits, spaces, \"_\" or \"-\", starting with a letter, digit or \"_\"."))
        .refine(|v| !RESERVED_KEYS.contains(&v.as_str().unwrap_or("")), "That property name is reserved; choose another.")
}

fn properties() -> Schema {
    let value = z::union(vec![z::string().max(500), z::number().finite(), z::boolean(), z::null()]);
    z::record(property_key(), value).super_refine(|value, ctx| {
        let count = value.as_object().map_or(0, Map::len);
        if count > MOST_PROPERTIES {
            ctx.add_issue(Issue::custom(format!("An event takes at most {MOST_PROPERTIES} properties.")));
        } else if stringify(value).len() > PROPERTIES_BYTES {
            ctx.add_issue(Issue::custom("An event's properties take at most 3,000 bytes in all."));
        }
    })
}

fn event_key() -> Schema {
    z::string().regex(r"^[A-Za-z0-9_-]{8,64}$", Some("An event key is 8 to 64 letters, digits, \"_\" or \"-\"."))
}

static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$").expect("host"));
static SCHEMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("schemed"));

fn visitor_token_in() -> Schema {
    bearer_text(z::string().min(24).max(200))
}

pub(crate) fn host_test(host: &str) -> bool {
    let length = js::len16(host);
    (1..=253).contains(&length) && HOST.is_match(host)
}

fn host_of(text: &str) -> Option<String> {
    let t = js::to_lower(js::trim(text));
    let host = if SCHEMED.is_match(&t) {
        crate::url::parse(&t)?.hostname
    } else {
        t.split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_owned()
    };
    host_test(&host).then_some(host)
}

static SECRET_JOINED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("password|passwd|passcode|passphrase|pwd|secret|card|cc(num|no|exp|csc|cvv)|cvv|cvc|csc|securitycode|iban|swift|sortcode|routing|accountnumber|accountno|accountnum|acctnumber|acctno|acctnum|accnumber|accno|bankaccount|socialsecurity|nationalinsurance|taxid|passport|onetimecode").expect("secret")
});
const SECRET_WORDS: [&str; 9] = ["pass", "pin", "otp", "cc", "ssn", "nin", "tin", "acct", "bic"];
static CAMEL: LazyLock<Regex> = LazyLock::new(|| Regex::new("([a-z0-9])([A-Z])").expect("camel"));
static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("non word"));
static SPACE_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}-]").expect("space dash"));
static CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9]{12,19}$").expect("card"));

fn words_of(name: &str) -> Vec<String> {
    let spaced = CAMEL.replace_all(name, "$1 $2");
    NON_WORD.split(&js::to_lower(&spaced)).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn luhn(digits: &str) -> bool {
    let mut sum = 0u32;
    for (i, c) in digits.bytes().rev().enumerate() {
        let mut d = u32::from(c - b'0');
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum % 10 == 0
}

pub fn capturable(name: &str, value: &str) -> bool {
    let words = words_of(name);
    if SECRET_JOINED.is_match(&words.concat()) || words.iter().any(|w| SECRET_WORDS.contains(&w.as_str())) {
        return false;
    }
    let digits = SPACE_DASH.replace_all(value, "");
    !(CARD.is_match(&digits) && luhn(&digits))
}

fn field_key(name: &str, taken: &mut HashSet<String>) -> String {
    let units: String = name.encode_utf16().map(|u| if u < 128 && (u8::try_from(u).is_ok_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')) { char::from(u as u8) } else { '_' }).collect();
    let stripped = units.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    let mut key: String = stripped.chars().take(60).collect();
    if key.is_empty() {
        key = "field".to_owned();
    }
    let mut out = key.clone();
    let mut n = 2;
    while taken.contains(&out) {
        out = format!("{key}_{n}");
        n += 1;
    }
    taken.insert(out.clone());
    out
}

fn field_keys(names: &[String]) -> HashMap<String, String> {
    let mut taken = HashSet::new();
    let mut out = HashMap::new();
    for name in names {
        let key = field_key(name, &mut taken);
        out.insert(name.clone(), key);
    }
    out
}

#[derive(Clone)]
struct TrackingRow {
    install_key: String,
    hosts: Vec<String>,
    consent: Value,
    identify_generation: i64,
    version: i64,
}

const TRACKING_COLUMNS: &str = "install_key, hosts, consent, identify_generation, version::text AS version";

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn tracking_row(row: &madops_base::db::Row) -> TrackingRow {
    TrackingRow {
        install_key: row.string("install_key"),
        hosts: strings(&row.value("hosts")),
        consent: row.value("consent"),
        identify_generation: row.i64("identify_generation").unwrap_or(0),
        version: row.i64("version").unwrap_or(0),
    }
}

async fn tracking_of(db: &Db, place: &Place, lock: bool) -> Result<Option<TrackingRow>, Error> {
    let sql = format!("SELECT {TRACKING_COLUMNS} FROM sites_tracking WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id]).await?.as_ref().map(tracking_row))
}

fn consent_of(saved: &Value) -> Value {
    tracking_banner_of(Some(saved)).regions_json()
}

fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>())
}

async fn make_tracking(db: &Db, place: &Place) -> Result<TrackingRow, Error> {
    let trashed = one(db, "SELECT install_key FROM sites_tracking WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NOT NULL FOR UPDATE", params![&place.sub_account_id, &place.account_id]).await?;
    let key = trashed.as_ref().map_or_else(|| format!("{TRACKING_PREFIX}{}", random_token()), |r| r.string("install_key"));
    if trashed.is_some() {
        db.execute("UPDATE sites_tracking SET deleted_at = NULL, hosts = '{}', consent = NULL, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id]).await?;
    } else {
        db.execute(
            "INSERT INTO sites_tracking (sub_account_id, account_id, install_key, hosts) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(key.as_str()), Param::from(Vec::<String>::new())],
        )
        .await?;
    }
    add_public_token(db, &NewPublicToken { kind: TRACKING_TOKEN.to_owned(), value: Some(key), plain: true, ..NewPublicToken::default() }).await?;
    tracking_of(db, place, true).await?.ok_or_else(|| Error::other("the tracking script vanished during the call"))
}

struct CapturedRow {
    id: String,
    form_key: String,
    page_url: String,
    fields: Vec<String>,
    mapping: Value,
    capturable: bool,
    reason: Option<String>,
    form_id: Option<String>,
    waiting: i64,
    version: i64,
}

const CAPTURED: &str = "SELECT id, form_key, page_url, fields, mapping, capturable, reason, form_id, version::text AS version,
    (SELECT count(*)::text FROM sites_captured_submissions w WHERE w.sub_account_id = sites_captured_forms.sub_account_id AND w.account_id = sites_captured_forms.account_id AND w.captured_form_id = sites_captured_forms.id) AS waiting FROM sites_captured_forms";

fn captured_row(r: &madops_base::db::Row) -> CapturedRow {
    CapturedRow {
        id: r.string("id"),
        form_key: r.string("form_key"),
        page_url: r.string("page_url"),
        fields: strings(&r.value("fields")),
        mapping: r.value("mapping"),
        capturable: r.bool("capturable").unwrap_or(false),
        reason: r.str("reason"),
        form_id: r.str("form_id"),
        waiting: r.i64("waiting").unwrap_or(0),
        version: r.i64("version").unwrap_or(0),
    }
}

fn captured_out(r: &CapturedRow) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("formKey".into(), json!(r.form_key));
    out.insert("pageUrl".into(), json!(page_only(Some(&r.page_url)).unwrap_or_else(|| r.page_url.clone())));
    out.insert("fields".into(), json!(r.fields));
    out.insert("mapping".into(), r.mapping.clone());
    out.insert("capturable".into(), json!(r.capturable));
    out.insert("reason".into(), json!(r.reason));
    out.insert("waiting".into(), json!(r.waiting));
    out
}

pub async fn own_networks(db: &Db, place: &Place) -> Result<Vec<String>, Error> {
    let found = one(db, "SELECT own_networks FROM sites_analytics_settings WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id]).await?;
    Ok(found.map(|r| strings(&r.value("own_networks"))).unwrap_or_default())
}

async fn taken_contact_of_device(db: &Db, place: &Place, hash: &str, outside: bool, proven: bool) -> Result<Option<DeviceContact>, Error> {
    let Some(named) = contact_of_device(db, place, hash, outside).await? else { return Ok(None) };
    if proven && !named.verified {
        return Ok(None);
    }
    take_records(db, place, std::slice::from_ref(&named.contact_id), &[]).await?;
    let found = find_records(db, place, std::slice::from_ref(&named.contact_id), false).await?;
    Ok(match found.get(&named.contact_id) {
        Some(record) if record.kind == "contact" && record.deleted_at.is_none() => Some(named),
        _ => None,
    })
}

fn version_of_row(row: Option<madops_base::db::Row>) -> i64 {
    row.and_then(|r| r.i64("version")).unwrap_or(0)
}

pub struct TrackingTarget;

#[async_trait]
impl RecordUndoTarget for TrackingTarget {
    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        Ok(tracking_of(db, place, true).await?.map(|r| r.version))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let Some(row) = tracking_of(db, place, true).await? else { return Ok(Restored::default()) };
            let gone = one(
                db,
                "UPDATE sites_tracking SET deleted_at = now(), version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 RETURNING version::text AS version",
                params![&place.sub_account_id, &place.account_id],
            )
            .await?;
            remove_public_token(db, TRACKING_TOKEN, &row.install_key).await?;
            return Ok(Restored { version: version_of_row(gone), ..Restored::default() });
        }
        if tracking_of(db, place, true).await?.is_none() {
            make_tracking(db, place).await?;
        }
        let hosts = state.get("hosts").map(strings).unwrap_or_default();
        let consent = state.get("consent");
        let saved = one(
            db,
            "UPDATE sites_tracking SET hosts = $3, consent = CASE WHEN $4::boolean THEN $5::jsonb ELSE consent END, version = version + 1, updated_at = now()
          WHERE sub_account_id = $1 AND account_id = $2 RETURNING version::text AS version",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(hosts),
                Param::from(consent.is_some()),
                consent.map_or(Param::Null, |c| Param::from(stringify(c))),
            ],
        )
        .await?;
        Ok(Restored { version: version_of_row(saved), ..Restored::default() })
    }
}

pub struct DeviceTarget;

#[async_trait]
impl RecordUndoTarget for DeviceTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_device_contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(contact_id) = state.get("contactId").and_then(Value::as_str) else { return Ok(Restored::default()) };
        let saved = one(
            db,
            "UPDATE sites_device_contacts SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, record_id, contact_id],
        )
        .await?;
        Ok(Restored { version: version_of_row(saved), ..Restored::default() })
    }
}

pub struct CapturedTarget;

#[async_trait]
impl RecordUndoTarget for CapturedTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_captured_forms WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let mapping = if state.is_null() { json!({}) } else { state.get("mapping").filter(|m| !m.is_null()).cloned().unwrap_or_else(|| json!({})) };
        let saved = one(
            db,
            "UPDATE sites_captured_forms SET mapping = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, record_id, stringify(&mapping)],
        )
        .await?;
        Ok(Restored { version: version_of_row(saved), ..Restored::default() })
    }
}

pub fn tracking_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(TRACKING_KIND, Arc::new(TrackingTarget)), (DEVICE_KIND, Arc::new(DeviceTarget)), (CAPTURED_KIND, Arc::new(CapturedTarget))]
}

pub async fn follow_device_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let found = rows(
        db,
        "SELECT id, version::text AS version FROM sites_device_contacts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    for row in &found {
        let id = row.string("id");
        let was = row.i64("version").unwrap_or(0);
        let moved = one(
            db,
            "UPDATE sites_device_contacts SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, &id, &merge.kept_id],
        )
        .await?;
        let now = moved.and_then(|r| r.i64("version")).unwrap_or(was + 1);
        changed(ctx, DEVICE_KIND, &id, Some((&json!({ "contactId": merge.merged_id }), was)), (&json!({ "contactId": merge.kept_id }), now));
    }
    Ok(())
}

pub async fn visit_timeline(ctx: &Ctx, place: &Place, subject: &TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if subject.record.kind != "contact" || !subject.types.iter().any(|t| t == VIEW_ENTRY) || !may_do(ctx, place, MODULE, RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let found = rows(
        db_of(ctx)?,
        "SELECT v.id, v.kind, v.host, v.path, v.product_id, v.project_id, v.at, p.name, v.event_name, v.properties, v.unverified FROM sites_visits v
       LEFT JOIN sites_projects p ON p.sub_account_id = v.sub_account_id AND p.account_id = v.account_id AND p.id = v.project_id
      WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.contact_id = $3 ORDER BY v.at DESC, v.id DESC LIMIT 200",
        params![&place.sub_account_id, &place.account_id, &subject.record.id],
    )
    .await?;
    Ok(found
        .iter()
        .map(|v| {
            let where_ = v.str("name").unwrap_or_else(|| v.string("host"));
            let path = v.string("path");
            let properties = v.value("properties");
            let told = match properties.as_object() {
                None => String::new(),
                Some(object) => madops_base::js::js_keys(object)
                    .into_iter()
                    .take(3)
                    .map(|key| {
                        let value = &object[key.as_str()];
                        let text = match value {
                            Value::String(text) => js::slice(text, 0, Some(40)),
                            other => stringify(other),
                        };
                        format!("{key}: {text}")
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            let summary = match v.string("kind").as_str() {
                "event" => format!(
                    "{}{} at {path} on {where_}",
                    v.str("event_name").unwrap_or_else(|| "Website event".to_owned()),
                    if told.is_empty() { String::new() } else { format!(" ({told})") }
                ),
                "product-view" => format!("Viewed a product at {path} on {where_}"),
                "cart-add" => format!("Added a product to the cart at {path} on {where_}"),
                _ => format!("Viewed {path} on {where_}"),
            };
            let summary = if v.bool("unverified").unwrap_or(false) { format!("Unverified visitor: {summary}") } else { summary };
            TimelineEntry { id: format!("{VIEW_ENTRY}:{}", v.string("id")), type_: VIEW_ENTRY.to_owned(), at: v.string("at"), ref_id: v.str("project_id"), field: None, summary: js::slice(&summary, 0, Some(140)) }
        })
        .collect())
}

pub fn banner_for(where_: &Where) -> Banner {
    match where_ {
        Where::Site { project, .. } => banner_of(&project.settings),
        Where::Outside { consent, .. } => tracking_banner_of(Some(consent)),
    }
}

const THEME: &str = "brands.theme.get";

async fn script_origin(ctx: &Ctx) -> Result<String, Error> {
    let all = deps(ctx)?;
    let host = match ctx.tools().call(THEME, json!({})).await? {
        CallResult::Ok { data, .. } => data.get("appHost").cloned(),
        CallResult::Err(_) => None,
    };
    Ok(match host {
        Some(Value::String(host)) if !host.is_empty() => {
            if host.contains("://") {
                host.trim_end_matches('/').to_owned()
            } else {
                format!("{}://{host}", all.sites_scheme)
            }
        }
        _ => format!("{}://{}", all.sites_scheme, all.sites_domain),
    })
}

async fn install_code(ctx: &Ctx, key: &str, capture: bool) -> Result<String, Error> {
    Ok(format!("<script>{TRACK_STUB}</script>\n<script async src=\"{}/_ps/track.js\" data-site-key=\"{key}\" data-capture=\"{}\"></script>", script_origin(ctx).await?, if capture { "on" } else { "off" }))
}

fn tracking_token() -> Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> {
    Arc::new(|input: &Value| {
        let key = input.get("siteKey").and_then(Value::as_str)?;
        key.starts_with(TRACKING_PREFIX).then(|| PublicToken { kind: TRACKING_TOKEN.to_owned(), value: key.to_owned() })
    })
}

fn sorted(hosts: &[String]) -> Vec<String> {
    let mut out = hosts.to_vec();
    out.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    out
}

fn named_hosts(given: &[Value], problems: &mut Vec<Problem>) -> Vec<String> {
    let mut named = Vec::new();
    for (i, text) in given.iter().enumerate() {
        let text = text.as_str().unwrap_or("");
        match host_of(text) {
            None => problems.push(Problem::new(format!("hosts.{i}"), format!("{text} is not a host name, such as shop.example.com."))),
            Some(host) => {
                if !named.contains(&host) {
                    named.push(host);
                }
            }
        }
    }
    named
}

fn event(ctx: &Ctx, type_: &str, record: Option<&str>, data: Value) {
    let mut out = BusinessEventInput::new(type_, data.as_object().cloned().unwrap_or_default());
    if let Some(id) = record {
        out.record_kind = Some("contact".to_owned());
        out.record_id = Some(id.to_owned());
    }
    ctx.activity.event(out);
}

async fn install(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut problems = Vec::new();
    let named = named_hosts(input["hosts"].as_array().map_or(&[][..], Vec::as_slice), &mut problems);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let found = tracking_of(db, &place, true).await?;
    let made = found.is_none();
    let row = match found {
        Some(row) => row,
        None => make_tracking(db, &place).await?,
    };
    let hosts = sorted(&unique(row.hosts.iter().cloned().chain(named)));
    let code = install_code(&ctx, &row.install_key, input["capture"] == true).await?;
    let answer = json!({ "siteKey": row.install_key, "code": code, "hosts": hosts });
    if made && same_value(&json!(hosts), &json!(row.hosts)) {
        changed(&ctx, TRACKING_KIND, &place.sub_account_id, None, (&json!({ "hosts": hosts }), row.version));
        return Ok(answer);
    }
    if same_value(&json!(hosts), &json!(sorted(&row.hosts))) {
        return Ok(kept(&ctx, answer));
    }
    let saved = one(
        db,
        "UPDATE sites_tracking SET hosts = $3, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 RETURNING version::text AS version",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(&hosts)],
    )
    .await?;
    let before = json!({ "hosts": row.hosts });
    changed(&ctx, TRACKING_KIND, &place.sub_account_id, (!made).then_some((&before, row.version)), (&json!({ "hosts": hosts }), version_of_row(saved)));
    Ok(answer)
}

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let given_token = input.get("visitorToken").and_then(Value::as_str);
    let referrer = input.get("referrer").and_then(Value::as_str);
    let where_ = where_is(db, &place, &all.sites_domain, &now, input["url"].as_str().unwrap_or(""), input.get("siteKey").and_then(Value::as_str)).await?;
    if matches!(where_, Where::Outside { .. }) {
        count_tracking(&ctx, true).await?;
    }
    let visitor = visitor_place(&ctx);
    let banner = banner_for(&where_);
    let mode = banner.mode(region_of(visitor.country.as_deref()));
    let choice = choice_of(db, &place, given_token).await?;
    let tracked = may_track(mode, choice.as_ref());
    let device = tracked.then(|| given_token.map_or_else(random_token, str::to_owned));
    let counted = !visitor.crawler && !in_networks(visitor.address.as_deref(), &own_networks(db, &place).await?);
    let (project, page) = match &where_ {
        Where::Site { project, page, .. } => (Some(project.as_ref()), page.clone()),
        Where::Outside { .. } => (None, None),
    };
    let version = match (project, &page) {
        (Some(project), Some(page)) => {
            let assigned = split_version_for(db, &place, &project.id, &page.id, device.as_deref()).await?;
            assigned.map(|version| if where_.url().param("ps-split") == Some("b") { "b" } else { version })
        }
        _ => None,
    };
    if !counted {
        return Ok(kept(&ctx, json!({ "counted": false, "visitorToken": device, "version": version })));
    }
    let kind = input.get("event").and_then(Value::as_str).unwrap_or("page-view");
    let hash = device.as_deref().map(device_hash);
    let named = match (&hash, given_token, project) {
        (Some(hash), Some(_), Some(project)) if connects_from(db, &place, project, visitor.country.as_deref(), hash).await?.is_some() => taken_contact_of_device(db, &place, hash, false, false).await?,
        (Some(hash), Some(_), None) => taken_contact_of_device(db, &place, hash, true, true).await?,
        _ => None,
    };
    let verified = named.as_ref().is_none_or(|n| n.verified);
    let contact_id = named.map(|n| n.contact_id);
    let mut visit_id = new_id();
    if let Some(hash) = &hash {
        let last = one(db, "SELECT visit_id, at FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, hash]).await?;
        if let Some(last) = last
            && ctx.now() - last.ms("at").unwrap_or(0) < VISIT_GAP_MS
        {
            visit_id = last.string("visit_id");
        }
    }
    let url = where_.url();
    let source = source_of(&url.href, referrer);
    let click = match &hash {
        None => None,
        Some(hash) => match click_in(url) {
            Some(click) => Some(click),
            None => last_click(db, &place, hash, &now).await?,
        },
    };
    let project_id = project.map(|p| p.id.clone());
    let path = {
        let cut = js::slice(&url.pathname, 0, Some(2000));
        if cut.is_empty() { "/".to_owned() } else { cut }
    };
    let id = new_id();
    let seconds = input.get("secondsOnPage").and_then(Value::as_f64).map(|s| (s + 0.5).floor() as i64);
    db.execute(
        "INSERT INTO sites_visits (sub_account_id, account_id, id, project_id, page_id, host, path, kind, product_id, at, visit_id, visitor_hash, contact_id, source, campaign, referrer_host, device, browser, country, region, city, seconds_on_page, version, click_id, click_kind, unverified)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            opt(project_id.as_deref()),
            opt(page.as_ref().map(|p| p.id.as_str())),
            Param::from(js::to_lower(&url.hostname)),
            Param::from(path.as_str()),
            Param::from(kind),
            opt(input.get("productId").and_then(Value::as_str)),
            Param::from(now.as_str()),
            Param::from(visit_id.as_str()),
            opt(hash.as_deref()),
            opt(contact_id.as_deref()),
            Param::from(source.source.as_str()),
            opt(source.campaign.as_deref()),
            opt(source.referrer_host.as_deref()),
            Param::from(visitor.device),
            Param::from(visitor.browser.as_str()),
            opt(visitor.country.as_deref()),
            opt(visitor.region.as_deref()),
            opt(visitor.city.as_deref()),
            seconds.map_or(Param::Null, Param::from),
            opt(version),
            opt(click.as_ref().map(|c| c.id.as_str())),
            opt(click.as_ref().map(|c| c.kind)),
            Param::from(!verified),
        ],
    )
    .await?;
    let full = format!("{}{path}", url.origin);
    if kind == "page-view" {
        let funnel_id = project.filter(|p| p.type_ == "funnel").map(|p| p.id.clone());
        let touch = if hash.is_none() { Value::Null } else { campaign_of(Some(&url.href), referrer).unwrap_or(Value::Null) };
        event(
            &ctx,
            PAGE_VIEWED,
            contact_id.as_deref(),
            json!({
                "viewId": id,
                "at": now,
                "projectId": project_id,
                "pageId": page.as_ref().map(|p| p.id.clone()),
                "path": page.as_ref().map_or_else(|| path.clone(), |p| p.path.clone()),
                "url": full,
                "contactId": contact_id,
                "verified": verified,
                "visitorId": hash.clone().unwrap_or_else(|| visit_id.clone()),
                "funnelId": funnel_id,
                "step": page.as_ref().map(|p| (p.index + 1).to_string()),
                "version": version,
                "crawler": false,
                "touch": touch,
            }),
        );
    } else {
        event(
            &ctx,
            if kind == "cart-add" { CART_ADDED } else { PRODUCT_VIEWED },
            contact_id.as_deref(),
            json!({ "viewId": id, "at": now, "projectId": project_id, "productId": input.get("productId").cloned().unwrap_or(Value::Null), "url": full, "contactId": contact_id, "verified": verified }),
        );
    }
    Ok(json!({ "counted": true, "visitorToken": device, "version": version }))
}

fn opt(value: Option<&str>) -> Param {
    value.map_or(Param::Null, Param::from)
}

pub async fn tie_visitor(ctx: &Ctx, page_url: &str, token: &str, contact_id: &str, proven: bool) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(ctx);
    let (project, host) = match where_is(db, &place, &deps(ctx)?.sites_domain, &now, page_url, None).await {
        Ok(Where::Site { project, url, .. }) => (project, js::to_lower(&url.hostname)),
        Ok(Where::Outside { .. }) | Err(Error::Tool(_)) => return Ok(false),
        Err(other) => return Err(other),
    };
    let visitor = visitor_place(ctx);
    if visitor.crawler || in_networks(visitor.address.as_deref(), &own_networks(db, &place).await?) {
        return Ok(false);
    }
    let hash = device_hash(token);
    let Some(from) = connects_from(db, &place, &project, visitor.country.as_deref(), &hash).await? else { return Ok(false) };
    tie_device(db, &place, &hash, contact_id, &host, &now, proven).await?;
    db.execute(
        "UPDATE sites_visits SET contact_id = $4, unverified = NOT $5::boolean
          WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 AND contact_id IS NULL AND project_id = $6 AND at >= $7::timestamptz AND country IS NOT DISTINCT FROM $8",
        params![&place.sub_account_id, &place.account_id, &hash, contact_id, proven, &project.id, &from, visitor.country.as_deref()],
    )
    .await?;
    Ok(true)
}

async fn tie_device(db: &Db, place: &Place, hash: &str, contact_id: &str, host: &str, now: &str, verified: bool) -> Result<(), Error> {
    db.execute(
        "INSERT INTO sites_device_contacts (sub_account_id, account_id, visitor_hash, id, contact_id, host, at, verified) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (sub_account_id, account_id, visitor_hash) DO UPDATE SET contact_id = EXCLUDED.contact_id, host = EXCLUDED.host, at = EXCLUDED.at, verified = EXCLUDED.verified, version = sites_device_contacts.version + 1",
        params![&place.sub_account_id, &place.account_id, hash, new_id(), contact_id, host, now, verified],
    )
    .await?;
    Ok(())
}

async fn tie(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = |key: &str| input[key].as_str().unwrap_or("");
    let tied = tie_visitor(&ctx, text("page"), text("visitorToken"), text("contactId"), false).await?;
    Ok(kept(&ctx, json!({ "tied": tied })))
}

async fn require_seen_contact(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str) -> Result<(), Error> {
    let records = find_records(db, place, &[contact_id.to_owned()], false).await?;
    let Some(contact) = records.get(contact_id) else { return Err(not_found().into()) };
    if contact.kind != "contact" || !seen_ids(ctx, place, std::slice::from_ref(contact)).await?.contains(contact_id) {
        return Err(not_found().into());
    }
    Ok(())
}

async fn views(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_seen_contact(&ctx, db, &place, &contact_id).await?;
    let key = list_key(&json!({ "list": "sites.page-views.list", "contactId": contact_id }));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let found = rows(
        db,
        &format!("SELECT host, path, at, kind, product_id, unverified FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND kind <> 'event' ORDER BY at DESC, id DESC LIMIT {} OFFSET {offset}", limit + 1),
        params![&place.sub_account_id, &place.account_id, &contact_id],
    )
    .await?;
    let views: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|v| json!({ "url": format!("https://{}{}", v.string("host"), v.string("path")), "at": v.string("at"), "kind": v.string("kind"), "productId": v.str("product_id"), "contactId": contact_id, "unverified": v.bool("unverified") == Some(true) }))
        .collect();
    Ok(json!({ "views": views, "cursor": if found.len() as i64 > limit { Some(write_cursor(offset + limit, &key)) } else { None } }))
}

fn ordered(object: &Map<String, Value>) -> Vec<(String, Value)> {
    madops_base::js::js_keys(object).into_iter().map(|k| (k.clone(), object[k.as_str()].clone())).collect()
}

async fn capture(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let page_url = input["pageUrl"].as_str().unwrap_or("");
    let site_key = input["siteKey"].as_str().unwrap_or("");
    let given_token = input.get("visitorToken").and_then(Value::as_str);
    let where_ = where_is(db, &place, &all.sites_domain, &now, page_url, Some(site_key)).await?;
    let Where::Outside { url, hosts, .. } = &where_ else { return Err(not_found().into()) };
    count_tracking(&ctx, false).await?;
    let taken: Vec<(String, String)> = ordered(input["fields"].as_object().unwrap_or(&Map::new()))
        .into_iter()
        .map(|(name, value)| (name, value.as_str().unwrap_or("").to_owned()))
        .filter(|(name, value)| capturable(name, value))
        .take(100)
        .collect();
    let frame = input.get("frameHost").and_then(Value::as_str).and_then(host_of);
    let page_host = js::to_lower(&url.hostname);
    let framed_out = frame.as_ref().is_some_and(|f| *f != page_host && !hosts.contains(f));
    let reason = if framed_out {
        let frame = frame.clone().unwrap_or_default();
        Some(format!("The form sits in a frame from {frame}, which is not a listed host, so its page does not allow capture; list {frame} to capture it."))
    } else {
        None
    };
    let form_key = input["formKey"].as_str().unwrap_or("");
    let before = one(db, &format!("{CAPTURED} WHERE sub_account_id = $1 AND account_id = $2 AND form_key = $3 FOR UPDATE"), params![&place.sub_account_id, &place.account_id, form_key]).await?.as_ref().map(captured_row);
    if before.is_none() {
        let known = one(db, "SELECT count(*)::text AS n FROM sites_captured_forms WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id]).await?;
        if known.and_then(|r| r.i64("n")).unwrap_or(0) >= MOST_CAPTURED_FORMS {
            return Ok(kept(&ctx, json!({ "captured": false, "submissionId": null })));
        }
    }
    let earlier = before.as_ref().map(|b| b.fields.clone()).unwrap_or_default();
    let names: Vec<String> = if framed_out { Vec::new() } else { taken.iter().map(|(n, _)| n.clone()).collect() };
    let fields: Vec<String> = unique(earlier.into_iter().chain(names)).into_iter().take(200).collect();
    let captured_form_id = one(
        db,
        "INSERT INTO sites_captured_forms (sub_account_id, account_id, id, form_key, page_url, fields, capturable, reason) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (sub_account_id, account_id, form_key) DO UPDATE SET fields = EXCLUDED.fields, capturable = EXCLUDED.capturable, reason = EXCLUDED.reason, updated_at = now() RETURNING id",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(new_id()),
            Param::from(form_key),
            Param::from(page_only(Some(page_url)).unwrap_or_else(|| url.origin.clone())),
            Param::from(&fields),
            Param::from(!framed_out),
            opt(reason.as_deref()),
        ],
    )
    .await?
    .map(|r| r.string("id"))
    .unwrap_or_default();
    let device = given_token.map(device_hash);
    let raw = Waiting {
        id: new_id(),
        captured_form_id,
        answers: taken.into_iter().filter(|(_, value)| !js::trim(value).is_empty()).map(|(name, value)| (name, json!(js::trim(&value)))).collect(),
        page_url: campaign_page(Some(page_url)).unwrap_or_else(|| url.origin.clone()),
        site_key: site_key.to_owned(),
        source: submission_source(db, &place, Some(page_url), None, device.as_deref(), &now).await?,
        country: visitor_place(&ctx).country,
        device_hash: device,
        client_hash: ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(device_hash),
        created_at: now.clone(),
    };
    if let Some(before) = before.as_ref().filter(|_| !framed_out)
        && let Some(id) = bring_in(&ctx, db, &place, before, raw.clone()).await?
    {
        return Ok(json!({ "captured": true, "submissionId": id }));
    }
    if !framed_out {
        hold(&ctx, db, &place, raw).await?;
    }
    event(&ctx, "sites.form.seen", None, json!({ "formKey": form_key, "capturable": !framed_out }));
    Ok(json!({ "captured": false, "submissionId": null }))
}

#[derive(Clone)]
struct Waiting {
    id: String,
    captured_form_id: String,
    answers: Map<String, Value>,
    page_url: String,
    site_key: String,
    source: Value,
    country: Option<String>,
    device_hash: Option<String>,
    client_hash: Option<String>,
    created_at: String,
}

async fn hold(ctx: &Ctx, db: &Db, place: &Place, raw: Waiting) -> Result<(), Error> {
    let oldest = iso_ms(ctx.now() - WAITING_KEPT_MS);
    db.execute("DELETE FROM sites_captured_submissions WHERE sub_account_id = $1 AND account_id = $2 AND created_at <= $3", params![&place.sub_account_id, &place.account_id, &oldest]).await?;
    let counted = one(
        db,
        "SELECT count(*)::text AS every, (count(*) FILTER (WHERE captured_form_id = $3))::text AS form, (count(*) FILTER (WHERE client_hash = $4))::text AS client FROM sites_captured_submissions WHERE sub_account_id = $1 AND account_id = $2",
        params![&place.sub_account_id, &place.account_id, &raw.captured_form_id, raw.client_hash.clone()],
    )
    .await?;
    let over = |column: &str, most: i64| counted.as_ref().and_then(|r| r.i64(column)).unwrap_or(0) >= most;
    if over("every", MOST_WAITING) || over("form", MOST_WAITING_OF_FORM) || over("client", MOST_WAITING_OF_CLIENT) {
        return Ok(());
    }
    let mut room = MOST_WAITING_BYTES;
    let answers: Map<String, Value> = raw
        .answers
        .into_iter()
        .filter(|(name, value)| {
            let size = name.len() + value.as_str().map_or(0, str::len);
            let fits = size <= room;
            room -= if fits { size } else { 0 };
            fits
        })
        .collect();
    if answers.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO sites_captured_submissions (sub_account_id, account_id, id, captured_form_id, answers, page_url, site_key, source, country, device_hash, client_hash, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        params![
            &place.sub_account_id,
            &place.account_id,
            &raw.id,
            &raw.captured_form_id,
            stringify(&Value::Object(answers)),
            &raw.page_url,
            &raw.site_key,
            stringify(&raw.source),
            raw.country,
            raw.device_hash,
            raw.client_hash,
            &raw.created_at
        ],
    )
    .await?;
    Ok(())
}

async fn bring_in(ctx: &Ctx, db: &Db, place: &Place, captured: &CapturedRow, raw: Waiting) -> Result<Option<String>, Error> {
    if captured.mapping.as_object().is_none_or(Map::is_empty) {
        return Ok(None);
    }
    let Some(form) = mapped_form(db, place, captured).await? else { return Ok(None) };
    let definition = if form.live.is_null() { form.draft.clone() } else { form.live.clone() };
    let names = unique(captured.fields.iter().cloned().chain(raw.answers.keys().cloned()));
    let keys = field_keys(&names);
    let answers: Map<String, Value> = raw.answers.into_iter().filter_map(|(name, value)| Some((keys.get(&name)?.clone(), value))).collect();
    let mapped = mapping_of(&definition, &answers);
    let sites_domain = deps(ctx)?.sites_domain.clone();
    let mut upsert = contact_values(&fields_of(&definition), &answers);
    let mut fitted = Fitted::default();
    if upsert.contains_key("email") || upsert.contains_key("phone") {
        let visit = submission_visit(db, place, &sites_domain, &raw.created_at, Some(&raw.page_url), SubmissionVisitor { hash: raw.device_hash.clone(), country: Some(raw.country.clone()) }, Some(&raw.site_key)).await?;
        let campaign = touch_of(&visit, Some(&raw.page_url), None);
        upsert.extend(arrival(&form, campaign.as_ref(), Some(&raw.page_url), None, &raw.source));
        upsert.insert("unproven".into(), json!(true));
        fitted = fit_contact(ctx, upsert, &mapped).await?;
    }
    let sub = Finished {
        id: raw.id.clone(),
        contact_id: fitted.contact_id,
        answers,
        page_url: Some(raw.page_url),
        source: raw.source,
        result: Value::Null,
        idempotency_key: None,
        device_hash: raw.device_hash,
        country: Some(raw.country),
        contact_made: fitted.made,
        client_hash: raw.client_hash,
        order_id: None,
        mapped: Some(mapped),
        unused: fitted.unused,
        site_key: Some(raw.site_key),
        join_device: true,
    };
    save_finished(ctx, &sites_domain, &form, &definition, sub, &raw.created_at).await?;
    Ok(Some(raw.id))
}

async fn mapped_form(db: &Db, place: &Place, captured: &CapturedRow) -> Result<Option<FormRow>, Error> {
    match &captured.form_id {
        Some(id) => load_form(db, place, id, false).await,
        None => Ok(None),
    }
}

async fn waiting_save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = json!({ "submissionId": null });
    let Some(id) = input.get("recordId").and_then(Value::as_str) else { return Ok(kept(&ctx, nothing)) };
    let raw = one(
        db,
        "SELECT id, captured_form_id, answers, page_url, site_key, source, country, device_hash, client_hash, created_at FROM sites_captured_submissions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await?
    .map(|r| Waiting {
        id: r.string("id"),
        captured_form_id: r.string("captured_form_id"),
        answers: r.value("answers").as_object().cloned().unwrap_or_default(),
        page_url: r.string("page_url"),
        site_key: r.string("site_key"),
        source: r.value("source"),
        country: r.str("country"),
        device_hash: r.str("device_hash"),
        client_hash: r.str("client_hash"),
        created_at: r.string("created_at"),
    });
    let Some(raw) = raw else { return Ok(kept(&ctx, nothing)) };
    let captured = one(db, &format!("{CAPTURED} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, &raw.captured_form_id]).await?.as_ref().map(captured_row);
    let Some(captured) = captured else { return Ok(kept(&ctx, nothing)) };
    let Some(saved) = bring_in(&ctx, db, &place, &captured, raw).await? else { return Ok(kept(&ctx, nothing)) };
    db.execute("DELETE FROM sites_captured_submissions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, &saved]).await?;
    Ok(json!({ "submissionId": saved }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let full = settings(input, ctx).await?;
    Ok(json!({ "siteKey": full["siteKey"], "code": full["code"], "hosts": full["hosts"] }))
}

async fn captured_list(db: &Db, place: &Place) -> Result<Vec<CapturedRow>, Error> {
    Ok(rows(db, &format!("{CAPTURED} WHERE sub_account_id = $1 AND account_id = $2 ORDER BY created_at, form_key"), params![&place.sub_account_id, &place.account_id]).await?.iter().map(captured_row).collect())
}

async fn forms_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = captured_list(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    let forms: Vec<Value> = found
        .iter()
        .map(|r| {
            let mut out = captured_out(r);
            out.insert("formId".into(), json!(r.form_id));
            Value::Object(out)
        })
        .collect();
    Ok(json!({ "forms": forms }))
}

fn inherited(name: &str) -> Option<String> {
    match name {
        "__proto__" => Some("[object Object]".to_owned()),
        "constructor" => Some("function Object() { [native code] }".to_owned()),
        "hasOwnProperty" | "isPrototypeOf" | "propertyIsEnumerable" | "toString" | "valueOf" | "toLocaleString" | "__defineGetter__" | "__defineSetter__" | "__lookupGetter__" | "__lookupSetter__" => Some(format!("function {name}() {{ [native code] }}")),
        _ => None,
    }
}

async fn forms_map(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let list = async || -> Result<Value, Error> { Ok(json!({ "forms": captured_list(db, &place).await?.iter().map(|r| Value::Object(captured_out(r))).collect::<Vec<_>>() })) };
    let form_key = input.get("formKey").and_then(Value::as_str);
    let given = input.get("mapping").and_then(Value::as_object);
    let (form_key, given) = match (form_key, given) {
        (None, None) => return Ok(kept(&ctx, list().await?)),
        (None, Some(_)) => return Err(invalid("formKey", "Name the captured form to map (formKey).").into()),
        (Some(_), None) => return Err(invalid("mapping", "Give the mapping: each field name to a Contact field.").into()),
        (Some(key), Some(mapping)) => (key, mapping),
    };
    let Some(row) = one(db, &format!("{CAPTURED} WHERE sub_account_id = $1 AND account_id = $2 AND form_key = $3 FOR UPDATE"), params![&place.sub_account_id, &place.account_id, form_key]).await?.as_ref().map(captured_row) else {
        return Err(not_found().into());
    };
    if !row.capturable {
        return Err(invalid("formKey", row.reason.clone().unwrap_or_else(|| "This form cannot be captured.".to_owned())).into());
    }
    let mut targets = mappable(&ctx).await?.text;
    targets.remove(ADDRESS_TARGET);
    let entries = ordered(given);
    let problems: Vec<Problem> = entries
        .iter()
        .filter_map(|(field, to)| {
            let to = to.as_str().unwrap_or("");
            (!to.is_empty() && !targets.contains(&format!("contact.{to}"))).then(|| {
                Problem::new(format!("mapping.{field}"), format!("{to} is not a Contact field; map to email, phone, name, firstName, lastName, companyName, city, dateOfBirth or a custom field's key."))
            })
        })
        .collect();
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let mapping: Map<String, Value> = entries.into_iter().filter(|(_, to)| to.as_str() != Some("")).collect();
    let form = mapped_form(db, &place, &row).await?.map(|form| form.id);
    if same_value(&Value::Object(mapping.clone()), &row.mapping) && form.is_some() && row.waiting == 0 {
        return Ok(kept(&ctx, list().await?));
    }
    let names = unique(row.fields.iter().cloned().chain(mapping.keys().cloned()));
    let keys = field_keys(&names);
    let fields: Vec<Value> = names
        .iter()
        .map(|name| {
            let to = mapping.get(name).map(|v| v.as_str().unwrap_or("").to_owned()).or_else(|| inherited(name));
            let type_ = match to.as_deref() {
                Some("email") => "email",
                Some("phone") => "phone",
                _ => "text",
            };
            json!({ "key": keys.get(name).cloned().unwrap_or_else(|| "field".to_owned()), "label": js::slice(name, 0, Some(200)), "type": type_, "mapTo": to.map(|t| format!("contact.{t}")) })
        })
        .collect();
    let form_id = match &form {
        None => {
            let host = crate::url::parse(&row.page_url).map_or_else(|| "an outside site".to_owned(), |u| u.hostname);
            let made = call_ok(&ctx, "sites.forms.create", json!({ "name": js::slice(&format!("Captured: {} on {host}", row.form_key), 0, Some(200)), "fields": fields })).await?;
            let id = made.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            call_ok(&ctx, "sites.forms.update", json!({ "id": id, "publish": true })).await?;
            id
        }
        Some(id) => {
            call_ok(&ctx, "sites.forms.update", json!({ "id": id, "fields": fields, "publish": true })).await?;
            id.clone()
        }
    };
    let saved = one(
        db,
        "UPDATE sites_captured_forms SET mapping = $4, form_id = $5, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &row.id, stringify(&Value::Object(mapping.clone())), &form_id],
    )
    .await?;
    changed(&ctx, CAPTURED_KIND, &row.id, Some((&json!({ "mapping": row.mapping }), row.version)), (&json!({ "mapping": mapping }), version_of_row(saved)));
    if !mapping.is_empty() {
        for waiting in rows(db, "SELECT id FROM sites_captured_submissions WHERE sub_account_id = $1 AND account_id = $2 AND captured_form_id = $3 ORDER BY created_at, id", params![&place.sub_account_id, &place.account_id, &row.id]).await? {
            let mut due = BusinessEventInput::new(WAITING_DUE, Map::new());
            due.record_kind = Some("sites-captured-submission".to_owned());
            due.record_id = Some(waiting.string("id"));
            ctx.activity.event(due);
        }
    }
    list().await
}

async fn record_event(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let given_token = input.get("visitorToken").and_then(Value::as_str);
    let referrer = input.get("referrer").and_then(Value::as_str);
    let where_ = where_is(db, &place, &all.sites_domain, &now, input["url"].as_str().unwrap_or(""), input.get("siteKey").and_then(Value::as_str)).await?;
    if !matches!(where_, Where::Outside { .. }) {
        return Err(not_found().into());
    }
    count_tracking(&ctx, true).await?;
    let visitor = visitor_place(&ctx);
    let banner = banner_for(&where_);
    let tracked = may_track(banner.mode(region_of(visitor.country.as_deref())), choice_of(db, &place, given_token).await?.as_ref());
    let device = tracked.then(|| given_token.map_or_else(random_token, str::to_owned));
    if visitor.crawler || in_networks(visitor.address.as_deref(), &own_networks(db, &place).await?) {
        return Ok(kept(&ctx, json!({ "recorded": false, "visitorToken": device })));
    }
    let hash = device.as_deref().map(device_hash);
    let known = match (&hash, given_token) {
        (Some(hash), Some(_)) => taken_contact_of_device(db, &place, hash, true, false).await?,
        _ => None,
    };
    let contact_id = known.as_ref().map(|k| k.contact_id.clone());
    let unverified = known.as_ref().is_some_and(|k| !k.verified);
    let mut visit_id = new_id();
    if let Some(hash) = &hash {
        let last = one(db, "SELECT visit_id, at FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3 ORDER BY at DESC LIMIT 1", params![&place.sub_account_id, &place.account_id, hash]).await?;
        if let Some(last) = last
            && ctx.now() - last.ms("at").unwrap_or(0) < VISIT_GAP_MS
        {
            visit_id = last.string("visit_id");
        }
    }
    let url = where_.url();
    let source = source_of(&url.href, referrer);
    let click = match &hash {
        None => None,
        Some(hash) => match click_in(url) {
            Some(click) => Some(click),
            None => last_click(db, &place, hash, &now).await?,
        },
    };
    let path = {
        let cut = js::slice(&url.pathname, 0, Some(2000));
        if cut.is_empty() { "/".to_owned() } else { cut }
    };
    let properties = input.get("properties").cloned().unwrap_or_else(|| json!({}));
    let id = new_id();
    let added = db
        .execute(
            "INSERT INTO sites_visits (sub_account_id, account_id, id, project_id, page_id, host, path, kind, product_id, at, visit_id, visitor_hash, contact_id, source, campaign, referrer_host, device, browser, country, region, city, click_id, click_kind, event_name, properties, event_key, unverified)
         VALUES ($1, $2, $3, NULL, NULL, $4, $5, 'event', NULL, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)
         ON CONFLICT (sub_account_id, account_id, event_key) WHERE event_key IS NOT NULL DO NOTHING",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id.as_str()),
                Param::from(js::to_lower(&url.hostname)),
                Param::from(path.as_str()),
                Param::from(now.as_str()),
                Param::from(visit_id.as_str()),
                opt(hash.as_deref()),
                opt(contact_id.as_deref()),
                Param::from(source.source.as_str()),
                opt(source.campaign.as_deref()),
                opt(source.referrer_host.as_deref()),
                Param::from(visitor.device),
                Param::from(visitor.browser.as_str()),
                opt(visitor.country.as_deref()),
                opt(visitor.region.as_deref()),
                opt(visitor.city.as_deref()),
                opt(click.as_ref().map(|c| c.id.as_str())),
                opt(click.as_ref().map(|c| c.kind)),
                Param::from(input["name"].as_str().unwrap_or("")),
                Param::from(stringify(&properties)),
                Param::from(input["eventKey"].as_str().unwrap_or("")),
                Param::from(unverified),
            ],
        )
        .await?;
    if added == 0 {
        return Ok(kept(&ctx, json!({ "recorded": true, "visitorToken": device })));
    }
    match &contact_id {
        Some(contact) => event(&ctx, TRACKED_EVENT, Some(contact), json!({ "trackedEventId": id, "contactId": contact, "verified": !unverified, "at": now })),
        None => event(&ctx, COUNTED_EVENT, None, json!({ "trackedEventId": id, "at": now })),
    }
    Ok(json!({ "recorded": true, "visitorToken": device }))
}

async fn identify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = now_iso(&ctx);
    let given_token = input.get("visitorToken").and_then(Value::as_str);
    let email = input.get("email").and_then(Value::as_str);
    let phone = input.get("phone").and_then(Value::as_str);
    let where_ = where_is(db, &place, &all.sites_domain, &now, input["url"].as_str().unwrap_or(""), input.get("siteKey").and_then(Value::as_str)).await?;
    if !matches!(where_, Where::Outside { .. }) {
        return Err(not_found().into());
    }
    if email.unwrap_or("").is_empty() && phone.unwrap_or("").is_empty() {
        return Err(invalid("email", "Give the email or the phone the visitor is known by.").into());
    }
    count_tracking(&ctx, true).await?;
    if let Some(address) = ctx.client_address.as_deref().filter(|a| !a.is_empty()) {
        ctx.services.count_attempt(IDENTIFY_ADDRESS, address).await?;
    }
    let value = signed_value(email, phone);
    let mut verified = false;
    if let Some(signature) = input.get("signature").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let install = tracking_of(db, &place, false).await?;
        let holds = match &install {
            None => false,
            Some(install) => signature_holds(&identify_secret(&all.preview_key()?, &place.sub_account_id, install.identify_generation), &value, signature),
        };
        if !holds {
            return Err(forbidden("The signature does not match: sign the email in lower case (or the phone as sent) with the current identify secret from Settings › External tracking.", None).into());
        }
        verified = true;
    }
    let visitor = visitor_place(&ctx);
    let banner = banner_for(&where_);
    let tracked = may_track(banner.mode(region_of(visitor.country.as_deref())), choice_of(db, &place, given_token).await?.as_ref());
    if !tracked || visitor.crawler || in_networks(visitor.address.as_deref(), &own_networks(db, &place).await?) {
        return Ok(kept(&ctx, json!({ "identified": false, "visitorToken": null })));
    }
    let device = given_token.map_or_else(random_token, str::to_owned);
    let hash = device_hash(&device);
    let host = js::to_lower(&where_.url().hostname);
    let asked = if !email.unwrap_or("").is_empty() { json!({ "email": email, "holds": true }) } else { phone.map_or_else(|| json!({}), |p| json!({ "phone": p, "holds": true })) };
    let matched = call_ok(&ctx, "contacts.match", asked).await?;
    let Some(contact_id) = matched.get("contactId").and_then(Value::as_str).map(str::to_owned) else {
        db.execute("DELETE FROM sites_device_contacts WHERE sub_account_id = $1 AND account_id = $2 AND visitor_hash = $3", params![&place.sub_account_id, &place.account_id, &hash]).await?;
        event(&ctx, IDENTIFIED, None, json!({ "contactId": null, "host": host, "verified": verified, "at": now }));
        return Ok(json!({ "identified": true, "visitorToken": device }));
    };
    tie_device(db, &place, &hash, &contact_id, &host, &now, verified).await?;
    join_device(db, &place, &hash, &contact_id, verified).await?;
    event(&ctx, IDENTIFIED, Some(&contact_id), json!({ "contactId": contact_id, "host": host, "verified": verified, "at": now }));
    Ok(json!({ "identified": true, "visitorToken": device }))
}

fn consent_schema() -> Schema {
    z::object([("eu", z::enumeration(&MODES)), ("uk", z::enumeration(&MODES)), ("us", z::enumeration(&MODES)), ("other", z::enumeration(&MODES))])
}

fn settings_out_schema() -> Schema {
    z::object([
        ("siteKey", z::string().nullable()),
        ("code", z::string().nullable()),
        ("hosts", z::array(z::string())),
        ("consent", consent_schema()),
        ("floor", z::partial_record(z::enumeration(&REGIONS), z::enumeration(&MODES))),
    ])
}

async fn settings_out(ctx: &Ctx, row: Option<&TrackingRow>, capture: bool) -> Result<Value, Error> {
    Ok(json!({
        "siteKey": row.map(|r| r.install_key.clone()),
        "code": match row { Some(r) => Some(install_code(ctx, &r.install_key, capture).await?), None => None },
        "hosts": row.map_or_else(Vec::new, |r| sorted(&r.hosts)),
        "consent": consent_of(row.map_or(&Value::Null, |r| &r.consent)),
        "floor": {},
    }))
}

async fn settings(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = tracking_of(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?;
    settings_out(&ctx, row.as_ref(), input["capture"] == true).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut problems = Vec::new();
    let given_hosts = input.get("hosts").and_then(Value::as_array);
    let mut named = named_hosts(given_hosts.map_or(&[][..], Vec::as_slice), &mut problems);
    let consent_given = input.get("consent").and_then(Value::as_object);
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    let found = tracking_of(db, &place, true).await?;
    let row = match &found {
        Some(row) => row.clone(),
        None => make_tracking(db, &place).await?,
    };
    let before = json!({ "hosts": sorted(&row.hosts), "consent": consent_of(&row.consent) });
    named.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    let mut consent = before["consent"].as_object().cloned().unwrap_or_default();
    for (region, mode) in consent_given.into_iter().flatten() {
        consent.insert(region.clone(), mode.clone());
    }
    let after = json!({ "hosts": if given_hosts.is_none() { before["hosts"].clone() } else { json!(named) }, "consent": consent });
    if found.is_some() && same_value(&after, &before) {
        return Ok(kept(&ctx, settings_out(&ctx, Some(&row), false).await?));
    }
    let saved = one(
        db,
        &format!("UPDATE sites_tracking SET hosts = $3, consent = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2
         RETURNING {TRACKING_COLUMNS}"),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(strings(&after["hosts"])), Param::from(stringify(&after["consent"]))],
    )
    .await?
    .as_ref()
    .map(tracking_row);
    changed(&ctx, TRACKING_KIND, &place.sub_account_id, found.as_ref().map(|_| (&before, row.version)), (&after, saved.as_ref().map_or(0, |s| s.version)));
    settings_out(&ctx, Some(saved.as_ref().unwrap_or(&row)), false).await
}

fn event_out(e: &madops_base::db::Row) -> Value {
    let contact = e.str("contact_id");
    json!({
        "id": e.string("id"),
        "name": e.string("event_name"),
        "url": format!("https://{}{}", e.string("host"), e.string("path")),
        "path": e.string("path"),
        "host": e.string("host"),
        "properties": e.value("properties"),
        "contactId": contact,
        "verified": contact.is_some() && !e.bool("unverified").unwrap_or(false),
        "at": e.string("at"),
    })
}

const EVENT_COLUMNS: &str = "id, event_name, host, path, properties, contact_id, unverified, at";

async fn events_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input.get("contactId").and_then(Value::as_str);
    let name = input.get("name").and_then(Value::as_str);
    if let Some(contact_id) = contact_id {
        require_seen_contact(&ctx, db, &place, contact_id).await?;
    }
    let key = list_key(&json!({ "list": "sites.tracking.events.list", "contactId": contact_id, "name": name }));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let found = rows(
        db,
        &format!(
            "SELECT {EVENT_COLUMNS} FROM sites_visits
          WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'event' AND ($3::uuid IS NULL OR contact_id = $3) AND ($4::text IS NULL OR event_name = $4)
          ORDER BY at DESC, id DESC LIMIT {} OFFSET {offset}",
            limit + 1
        ),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), opt(contact_id), opt(name)],
    )
    .await?;
    let page: Vec<_> = found.iter().take(limit as usize).collect();
    let ids: Vec<String> = page.iter().filter_map(|e| e.str("contact_id")).collect();
    let hidden = unseen_ids(&ctx, &place, &ids).await?;
    let events: Vec<Value> = page.iter().filter(|e| e.str("contact_id").is_none_or(|c| !hidden.contains(&c))).map(|e| event_out(e)).collect();
    Ok(json!({ "events": events, "cursor": if found.len() as i64 > limit { Some(write_cursor(offset + limit, &key)) } else { None } }))
}

async fn event_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = one(db, &format!("SELECT {EVENT_COLUMNS} FROM sites_visits WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'event'"), params![&place.sub_account_id, &place.account_id, input["id"].as_str().unwrap_or("")]).await?;
    let Some(found) = found else { return Err(not_found().into()) };
    if let Some(contact) = found.str("contact_id")
        && unseen_ids(&ctx, &place, std::slice::from_ref(&contact)).await?.contains(&contact)
    {
        return Err(not_found().into());
    }
    Ok(event_out(&found))
}

async fn rotate(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = tracking_of(db, &place, true).await? else {
        return Err(invalid("siteKey", "There is no tracking script yet: get its code first (sites.tracking.install).").into());
    };
    let key = format!("{TRACKING_PREFIX}{}", random_token());
    let saved = one(
        db,
        &format!("UPDATE sites_tracking SET install_key = $3, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 RETURNING {TRACKING_COLUMNS}"),
        params![&place.sub_account_id, &place.account_id, &key],
    )
    .await?
    .as_ref()
    .map(tracking_row);
    remove_public_token(db, TRACKING_TOKEN, &row.install_key).await?;
    add_public_token(db, &NewPublicToken { kind: TRACKING_TOKEN.to_owned(), value: Some(key.clone()), plain: true, ..NewPublicToken::default() }).await?;
    let hosts = sorted(&row.hosts);
    let consent = consent_of(&row.consent);
    changed(
        &ctx,
        TRACKING_KIND,
        &place.sub_account_id,
        Some((&json!({ "hosts": hosts, "consent": consent, "siteKey": row.install_key }), row.version)),
        (&json!({ "hosts": hosts, "consent": consent, "siteKey": key }), saved.as_ref().map_or(row.version + 1, |s| s.version)),
    );
    event(&ctx, KEY_ROTATED, None, json!({ "at": now_iso(&ctx) }));
    settings_out(&ctx, Some(saved.as_ref().unwrap_or(&row)), false).await
}

async fn secret_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = tracking_of(db_of(&ctx)?, &place, false).await?;
    Ok(json!({ "secret": match row { Some(row) => Some(identify_secret(&all.preview_key()?, &place.sub_account_id, row.identify_generation)), None => None } }))
}

async fn secret_rotate(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(row) = tracking_of(db, &place, true).await? else {
        return Err(invalid("siteKey", "There is no tracking script yet: get its code first (sites.tracking.install).").into());
    };
    let saved = one(
        db,
        "UPDATE sites_tracking SET identify_generation = identify_generation + 1, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 RETURNING identify_generation, version::text AS version",
        params![&place.sub_account_id, &place.account_id],
    )
    .await?;
    let generation = saved.as_ref().and_then(|s| s.i64("identify_generation")).unwrap_or(row.identify_generation + 1);
    let proven = rows(db, "SELECT id FROM sites_device_contacts WHERE sub_account_id = $1 AND account_id = $2 AND verified ORDER BY id FOR UPDATE", params![&place.sub_account_id, &place.account_id]).await?;
    if !proven.is_empty() {
        let ids: Vec<String> = proven.iter().map(|r| r.string("id")).collect();
        db.execute(
            "UPDATE sites_device_contacts SET verified = false, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(ids)],
        )
        .await?;
    }
    let hosts = sorted(&row.hosts);
    let consent = consent_of(&row.consent);
    changed(
        &ctx,
        TRACKING_KIND,
        &place.sub_account_id,
        Some((&json!({ "hosts": hosts, "consent": consent, "identifyGeneration": row.identify_generation }), row.version)),
        (&json!({ "hosts": hosts, "consent": consent, "identifyGeneration": generation }), saved.as_ref().and_then(|s| s.i64("version")).unwrap_or(row.version + 1)),
    );
    event(&ctx, SECRET_ROTATED, None, json!({ "generation": generation, "at": now_iso(&ctx) }));
    Ok(json!({ "secret": identify_secret(&all.preview_key()?, &place.sub_account_id, generation) }))
}

fn tracking_visitor(may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry { token: tracking_token(), may_call, ..visitor_entry(true, false) }
}

const SAMPLE_KEY: &str = "trk_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn hosts_input() -> Schema {
    z::array(z::string().min(1).max(300)).max(100)
}

fn event_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("url", z::string()),
        ("path", z::string()),
        ("host", z::string()),
        ("properties", z::record(z::string(), z::unknown()).nullable()),
        ("contactId", ID.clone().nullable()),
        ("verified", z::boolean()),
        ("at", z::bounded_instant()),
    ])
}

fn secret_out() -> Schema {
    z::object([("secret", bearer_text(z::string()).nullable())])
}

async fn page_place(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let found = page_place_of(db_of(&ctx)?, &place_of(&ctx.tenant)?, &deps.sites_domain, &now_iso(&ctx), input["page"].as_str().unwrap_or("")).await?.unwrap_or_default();
    let of = |key: &str| found.get(key).cloned().unwrap_or(Value::Null);
    Ok(json!({ "pageId": of("pageId"), "funnelId": of("funnelId"), "step": of("step"), "version": of("version") }))
}

async fn refer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let given: Map<String, Value> = ["ref", "email", "clickedAt"].iter().filter_map(|k| Some(((*k).to_owned(), input.get(*k)?.clone()))).collect();
    let made = call_ok(&ctx, REFERRAL_RECORD, Value::Object(given)).await?;
    Ok(json!({ "recorded": made["recorded"] }))
}

pub fn tools() -> Vec<Tool> {
    let edit = || Permission { module: MODULE, action: RoleAction::Edit };
    let view = || Permission { module: MODULE, action: RoleAction::View };
    let create = || Permission { module: MODULE, action: RoleAction::Create };
    let captured_form = |with_id: bool| {
        let mut fields = vec![
            ("formKey", z::string()),
            ("pageUrl", z::string()),
            ("fields", z::array(z::string())),
            ("mapping", z::record(z::string(), z::string())),
            ("capturable", z::boolean()),
            ("reason", z::string().nullable()),
            ("waiting", z::number().int()),
        ];
        if with_id {
            fields.push(("formId", ID.clone().nullable()));
        }
        z::object([("forms", z::array(z::object(fields)))])
    };
    vec![
        record_tool(Tool {
            name: "sites.tracking.install",
            title: "Get the tracking script for outside websites",
            description: "The tracking script to paste on outside websites, loaded from the Brand's own app host, and the hosts it works on: each host named here is added to the list (sites.tracking.update sets the whole list and the consent setting). On a listed host it records page views (counted in site analytics; a known visitor's on their Contact's timeline), optionally captures forms you cannot edit for mapping (advanced, capture true), and takes the website's own calls: pst.track(name, properties) for an event, pst.identify({ email, phone, signature }) for who the visitor is (signed by the website's server with the identify secret, sites.tracking.secret.get, to be proven), and pst.consent({ analytics, marketing, preferences }) for the choice made in the website's own banner. A copy on a host not listed records nothing.",
            input: z::object([("hosts", hosts_input()), ("capture", z::boolean().optional())]),
            output: z::object([("siteKey", z::string()), ("code", z::string()), ("hosts", z::array(z::string()))]),
            tables: vec!["sites_tracking"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec![THEME],
            examples: vec![json!({ "hosts": ["shop.example.com"] })],
            handler: handler(install),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.get",
            title: "Read the tracking script for outside websites",
            description: "The tracking script to paste on outside websites (loaded from the Brand's own app host) and the hosts it works on, as sites.tracking.install made them; null code and no hosts before the first install. Reading it makes no key.",
            input: z::object([]),
            output: z::object([("siteKey", z::string().nullable()), ("code", z::string().nullable()), ("hosts", z::array(z::string()))]),
            action_class: ActionClass::Read,
            permission: view(),
            includes: vec![THEME],
            examples: vec![json!({})],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.settings.get",
            title: "Read the tracking script's settings",
            description: "Use capture true only for forms whose HTML cannot change. The tracking script for outside websites as Settings shows it: its key and code (loaded from the Brand's own app host; null before the first sites.tracking.install), the hosts it works on, and whether it asks consent before tracking in each region of the visitor's country (consent: ask, notice or off for eu, uk, us and other).",
            input: z::object([("capture", z::boolean().optional())]),
            output: settings_out_schema(),
            action_class: ActionClass::Read,
            permission: view(),
            includes: vec![THEME],
            examples: vec![json!({})],
            handler: handler(settings),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.update",
            title: "Change the tracking script's websites and consent",
            description: "Sets the hosts the tracking script for outside websites works on (the whole list: a host left out is taken off, and a copy of the script there records nothing more), and whether it asks consent before tracking in each region of the visitor's country: ask (nothing that names a visitor is kept until the website tells the script they accepted), notice (kept unless they refused) or off. Every region is off until set. Makes the script's key when there is none yet. Undo puts back both as they were.",
            input: z::object([("hosts", hosts_input().optional()), ("consent", z::partial_record(z::enumeration(&REGIONS), z::enumeration(&MODES)).optional())]),
            output: settings_out_schema(),
            tables: vec!["sites_tracking"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec![THEME],
            examples: vec![json!({ "hosts": ["shop.example.com", "www.example.com"], "consent": { "us": "notice", "other": "ask" } })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.rotate",
            title: "Rotate the tracking script's key",
            description: "Gives the tracking script for outside websites a new key at once: the old key records nothing from then on (every view, event, identify, captured form and consent choice sent with it is refused), so the new install code must be pasted on each website. Visitors' devices start again as new ones. The identify secret stays as it is (sites.tracking.secret.rotate changes it). It cannot be undone: rotate again for another key.",
            input: z::object([]),
            output: settings_out_schema(),
            tables: vec!["sites_tracking"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The old key is refused for good; rotate again for another."),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: edit(),
            includes: vec![THEME],
            examples: vec![json!({})],
            handler: handler(rotate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.secret.get",
            title: "Read the identify secret",
            description: "The secret the website's own server signs an identify with (pst.identify({ email, signature })): signature = hex HMAC-SHA256 of the email in lower case (else the phone exactly as sent), keyed by this secret. A signed identify proves who the visitor is, so their events are verified; keep it on the server, never in a page. Null before the first sites.tracking.install, and for anyone but a person whose Role may edit in Sites.",
            input: z::object([]),
            output: secret_out(),
            action_class: ActionClass::Read,
            bearer: Some((vec!["secret"], RoleAction::Edit)),
            permission: view(),
            examples: vec![json!({})],
            handler: handler(secret_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.secret.rotate",
            title: "Rotate the identify secret",
            description: "Gives the identify secret a new value at once: an identify signed with the old one is refused from then on, so the website's server must sign with the new one (sites.tracking.secret.get reads it again), and every device a signature had proven is unproven until it is signed in again (its next events unverified). The tracking key stays as it is. It cannot be undone: rotate again for another.",
            input: z::object([]),
            output: secret_out(),
            not_shown_once: vec!["secret"],
            bearer: Some((vec!["secret"], RoleAction::Edit)),
            tables: vec!["sites_tracking"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The old secret is refused for good; rotate again for another."),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: edit(),
            examples: vec![json!({})],
            handler: handler(secret_rotate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.visits.record",
            title: "Record a view",
            description: "For a page's tracking script: a page view, product view or cart addition on a published site of the Sub-account or a listed outside host. Counted in the totals with where it came from (never the visitor's address); the Sub-account's own networks and crawlers are not counted. Only where the visitor allowed tracking (or the banner does not ask where they are) is an identifier kept (visitorToken) and a known visitor's view put on their Contact's timeline: on a site whose consent banner has pagesOnContact on, one tied to a Contact there (the view is marked unverified unless they proved who they are); on an outside host, one proven by a form captured on that device or a signed identify, never by an identify with no signature. A device is its visitorToken.",
            input: z::object([
                ("url", z::string().max(2000)),
                ("siteKey", z::string().max(100).optional()),
                ("visitorToken", visitor_token_in().optional()),
                ("referrer", z::string().max(2000).optional()),
                ("event", z::enumeration(&["page-view", "product-view", "cart-add"]).optional()),
                ("productId", ID.clone().optional()),
                ("secondsOnPage", z::number().min(0.0).max(86_400.0).optional()),
            ]),
            output: z::object([("counted", z::boolean()), ("visitorToken", z::string().nullable()), ("contactId", z::null().optional()), ("version", z::string().nullable())]),
            not_shown_once: vec!["visitorToken"],
            tables: vec!["sites_visits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A view stays counted."),
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(visitor_entry(true, false)),
            attempt_limits: tracking_limits(),
            examples: vec![json!({ "url": "https://0190a1b2c3d4e5f6a7b8c9d0e1f2a3b4.web.madops.localhost/" })],
            handler: handler(record),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.visits.place",
            title: "Which page an address is",
            description: "From inside payments.checkouts.create only: the published page a sale came from, and, in a funnel, its step and the version shown. All null for an address that is no page of ours.",
            input: z::object([("page", z::string().max(2000))]),
            output: z::object([("pageId", z::string().nullable()), ("funnelId", z::string().nullable()), ("step", z::string().nullable()), ("version", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Visitor]].concat(),
            visitor: Some(VisitorEntry { token: Arc::new(|_| None), ..visitor_entry(true, true) }),
            nested_in: Some(vec!["payments.checkouts.create"]),
            examples: vec![json!({ "page": "https://acme.example/order" })],
            handler: handler(page_place),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.visits.tie",
            title: "Tie a visitor to the Contact they have just made",
            description: "From inside calendars.bookings.create only: ties whoever booked from a page of a site to the Contact their own details have just made, as an unverified visitor, and shows there the pages they opened. It ties nobody, and answers so, unless the site has pagesOnContact on and the visitor allowed it.",
            input: z::object([("page", z::string().max(2000)), ("visitorToken", bearer_text(z::string().max(200))), ("contactId", ID.clone())]),
            output: z::object([("tied", z::boolean())]),
            tables: vec!["sites_device_contacts"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What a visitor opened stays on their Contact."),
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(VisitorEntry { token: Arc::new(|_| None), ..visitor_entry(true, true) }),
            nested_in: Some(vec!["calendars.bookings.create"]),
            examples: vec![json!({ "page": "https://acme.example/book", "visitorToken": "0123456789abcdef01234567", "contactId": EXAMPLE_ID })],
            handler: handler(tie),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.referrals.record",
            title: "Record a referral on a site",
            description: "For a site's own scripts: credits the affiliate whose link brought the visitor (ref) when they give their email on a published site, a listed outside host (siteKey) or a form's own page (formId). affiliates.referrals.record decides whether it counts.",
            input: z::object([
                ("siteKey", z::string().max(100).optional()),
                ("formId", ID.clone().optional()),
                ("ref", z::string().min(22).max(64)),
                ("email", z::string().trim().email().max(320)),
                ("clickedAt", z::datetime().optional()),
            ]),
            output: z::object([("recorded", z::boolean())]),
            tables: vec!["affiliate_referrals", "affiliate_commissions"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A referral is what happened; a later referral of the same Contact wins over it."),
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(VisitorEntry {
                token: Arc::new(|input: &Value| match input.get("formId").and_then(Value::as_str) {
                    Some(form) => Some(PublicToken { kind: FORM_TOKEN.to_owned(), value: form.to_owned() }),
                    None => site_token()(input),
                }),
                may_call: vec![REFERRAL_RECORD],
                ..visitor_entry(true, true)
            }),
            includes: vec![REFERRAL_RECORD],
            examples: vec![json!({ "siteKey": "0123456789abcdef", "ref": "AbCdEfGhIjKlMnOpQrStUvWx", "email": "bob@example.com" })],
            handler: handler(refer),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.events.record",
            title: "Record a website event",
            description: "For the tracking script on a listed outside host (its track call): one event the website's own code tracks, by its name (such as 'Pricing viewed') with up to 25 flat properties (text up to 500 characters, numbers, true, false or null; 3,000 bytes in all), on the page it happened on. Its name, page and properties are whatever the visitor's browser sends, so they stay untrusted text. It joins the visitor's visit and keeps where the visit came from (its source, campaign and ad click) as a view does. Every event is counted (never the visitor's address; the Sub-account's own networks and crawlers are not); only where the visitor may be tracked (the tracking script's consent setting for their country, or the choice they made) is the device kept, and a known visitor's event shows on their Contact's activity and starts the workflows waiting for it: verified when a form sent on that device or a signed identify named her, unverified when only an identify with no signature did (a workflow starts from an unverified one only when it takes unverified visitors). The script makes an eventKey for each event, so one sent again is recorded once. Calls from one address, and to one Sub-account, are limited each minute.",
            input: z::object([
                ("siteKey", z::string().max(100)),
                ("url", z::string().max(2000)),
                ("name", event_name()),
                ("properties", properties().optional()),
                ("eventKey", event_key()),
                ("visitorToken", visitor_token_in().optional()),
                ("referrer", z::string().max(2000).optional()),
            ]),
            output: z::object([("recorded", z::boolean()), ("visitorToken", z::string().nullable())]),
            not_shown_once: vec!["visitorToken"],
            tables: vec!["sites_visits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An event stays recorded."),
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(tracking_visitor(Vec::new())),
            attempt_limits: tracking_limits(),
            examples: vec![json!({ "siteKey": SAMPLE_KEY, "url": "https://shop.example.com/pricing", "name": "Pricing viewed", "properties": { "plan": "pro" }, "eventKey": "e1f2a3b4c5d6" })],
            handler: handler(record_event),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.identify",
            title: "Name the visitor of an outside website",
            description: "For the tracking script on a listed outside host (its identify call): the email, or the phone, the website's own code knows the visitor by (someone who signed in), with the signature its server made of it to prove it: the hex HMAC-SHA256 of the email in lower case (else the phone exactly as sent), keyed by the identify secret (sites.tracking.secret.get). A signature that does not match (forged, or made with a secret rotated since) is refused. Only where the visitor may be tracked, the live Contact holding that email (else that phone; with a signature, only the value signed) is found: nothing is ever added or changed, and the answer is the same whether a Contact holds it or not. From then on this device's events are hers, verified when signed, unverified when not (a workflow starts from an unverified one only when it takes unverified visitors); a signed identify also gives her its views, and its earlier views and events that named no one join her (none of those starts a workflow; unsigned, only its events, unverified). An identify of someone no Contact holds leaves the device naming no one. A visitor who may not be tracked is told nothing was kept. Calls from one address are limited each minute, and identifies each hour.",
            input: z::object([
                ("siteKey", z::string().max(100)),
                ("url", z::string().max(2000)),
                ("visitorToken", visitor_token_in().optional()),
                ("email", z::string().trim().max(320).optional()),
                ("phone", z::string().trim().max(40).optional()),
                ("signature", z::string().trim().max(200).optional()),
            ]),
            output: z::object([("identified", z::boolean()), ("visitorToken", z::string().nullable())]),
            not_shown_once: vec!["visitorToken"],
            tables: vec!["sites_device_contacts", "sites_visits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A device names whoever it names last: the visitor signs in or sends a form again; an erasure of the Contact forgets the device."),
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(tracking_visitor(vec!["contacts.match"])),
            attempt_limits: tracking_limits().into_iter().chain([identify_address()]).collect(),
            examples: vec![json!({ "siteKey": SAMPLE_KEY, "url": "https://shop.example.com/account", "email": "ada@example.com", "signature": "a".repeat(64) })],
            handler: handler(identify),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.page-views.list",
            title: "A Contact's page views",
            description: "A known Contact's page views, product views and cart additions on the Sub-account's sites and tracked outside websites, newest first. unverified: the visitor gave the details that made this Contact and never proved who they are.",
            input: z::object([("contactId", ID.clone()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]),
            output: z::object([
                (
                    "views",
                    z::array(z::object([("url", z::string()), ("at", z::bounded_instant()), ("kind", z::enumeration(&["page-view", "product-view", "cart-add"])), ("productId", ID.clone().nullable()), ("contactId", ID.clone().nullable()), ("unverified", z::boolean())])),
                ),
                ("cursor", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "contactId": EXAMPLE_ID })],
            handler: handler(views),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.events.list",
            title: "List website events",
            description: "The events outside websites tracked through the tracking script, newest first: each with its name, its page, its properties (what the visitor's browser sent: untrusted text) and its Contact when the visitor was known, verified or not (a Contact the caller does not see is left out with its events). With contactId, that Contact's events alone; with name, one event's. For Settings' recent events, a trigger's property names and a Contact's activity.",
            input: z::object([("contactId", ID.clone().optional()), ("name", z::string().trim().min(1).max(100).optional()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(100.0).optional())]),
            output: z::object([("events", z::array(event_out_schema())), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "name": "Pricing viewed", "limit": 20 })],
            handler: handler(events_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.events.get",
            title: "Read a website event",
            description: "One event an outside website tracked, by its id: its name, page, properties (what the visitor's browser sent: untrusted text), its Contact and whether she was proven (verified). Workflows read a website.event's facts from here, so an erasure, which blanks the event, leaves them nothing. Not found for one whose Contact the caller does not see.",
            input: z::object([("id", ID.clone())]),
            output: event_out_schema(),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(event_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.capture",
            title: "Capture an outside site's form",
            description: "For the tracking script on a listed outside host: a submission of that site's own form. Password, card and account number fields are never taken. A form in a frame from a host not listed is not captured, and the mapping screen says why. What comes in before the form is mapped waits, for at most 90 days, and is brought in with the mapping; once mapped, each is saved as a submission of the Sites form made for it, matching or making the Contact as our forms do. An answer the Contact cannot take stays on the submission, which says why.",
            input: z::object([
                ("siteKey", z::string().max(100)),
                ("pageUrl", z::string().max(2000)),
                ("formKey", z::string().min(1).max(200)),
                ("fields", z::record(z::string().max(200), z::string().max(10_000))),
                ("frameHost", z::string().max(300).optional()),
                ("visitorToken", visitor_token_in().optional()),
            ]),
            output: z::object([("captured", z::boolean()), ("contactId", z::null().optional()), ("submissionId", ID.clone().nullable())]),
            tables: vec!["sites_captured_forms", "sites_captured_submissions", "sites_submissions"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: "A captured submission is taken out with sites.submissions.delete.", leaves: vec![crate::forms::store::SUBMISSION_KIND] },
            permission: create(),
            principals: vec![PrincipalKind::Visitor],
            visitor: Some(tracking_visitor(vec!["contacts.upsert"])),
            attempt_limits: tracking_limits(),
            examples: vec![json!({ "siteKey": SAMPLE_KEY, "pageUrl": "https://shop.example.com/contact", "formKey": "contact", "fields": { "email": "ada@example.com" } })],
            handler: handler(capture),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.waiting.save",
            title: "Save a submission that waited for its mapping",
            description: "The platform's own job: once a captured outside form is mapped, saves each submission that waited for it, once, as a submission of the Sites form made for it, dated when it was sent. It reads the submission it kept, never answers from the event.",
            input: event_job_input(),
            output: z::object([("submissionId", ID.clone().nullable())]),
            tables: vec!["sites_captured_submissions", "sites_submissions"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: "A captured submission is taken out with sites.submissions.delete.", leaves: vec![crate::forms::store::SUBMISSION_KIND] },
            permission: create(),
            principals: vec![PrincipalKind::System],
            on_events: vec![WAITING_DUE],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["contacts.upsert"],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": WAITING_DUE, "recordKind": "sites-captured-submission", "recordId": EXAMPLE_ID })],
            handler: handler(waiting_save),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.forms.list",
            title: "List captured outside forms",
            description: "Advanced option for forms whose HTML cannot change. The outside forms the tracking script captured, first captured first: each with its key, the page it was on, its field names, its mapping to Contact fields (empty until mapped with sites.tracking.forms.map), how many submissions wait for that mapping, whether it can be captured and why not, and the Sites form its captures are saved as once mapped.",
            input: z::object([]),
            output: captured_form(true),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({})],
            handler: handler(forms_list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.tracking.forms.map",
            title: "Map captured outside forms",
            description: "Advanced option for forms whose HTML cannot change. The outside forms the tracking script captured, with their fields, mapping and whether they can be captured (and why not). With formKey and mapping, maps that form's field names to Contact fields (email, phone, name, firstName, lastName, companyName, city, dateOfBirth, or a custom field's key): the submissions that waited for it and every later one are saved as submissions of a Sites form made for it, matching or making the Contact.",
            input: z::object([("formKey", z::string().min(1).max(200).optional()), ("mapping", z::record(z::string().max(200), z::string().max(100)).optional())]),
            output: captured_form(false),
            tables: vec!["sites_captured_forms", "sites_projects", "sites_versions", "sites_forms"],
            action_class: ActionClass::Reversible,
            permission: edit(),
            includes: vec!["custom-fields.list", "sites.forms.create", "sites.forms.update"],
            examples: vec![json!({})],
            handler: handler(forms_map),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
