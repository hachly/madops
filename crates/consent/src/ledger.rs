// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Borrow;
use std::collections::HashMap;
use hmac::{Hmac, KeyInit, Mac};
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Database, Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;
use madops_base::record::{json_object, rows, text};
use madops_base::shared::email::normalise_email;
use madops_base::shared::hidden_addresses::HiddenAddresses;
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::channels::{Reach, channel_of, channels_reaching, same_channel};
use crate::contacts::{ContactInfo, Dest, destinations_of};
use crate::scope::{SubPlace, principal_of};

pub const ENTRY_KIND: &str = "consent-entry";

const WRITTEN_SOURCES: [&str; 2] = ["web-form", "signed-form"];

pub const CHANNEL_HANDLERS: [&str; 2] = ["provider", "app"];

const CHAT_WRITERS: [&str; 2] = ["visitor", "member"];

pub fn is_written(source: &str, confirmed: bool) -> bool {
    WRITTEN_SOURCES.contains(&source) || (source == "keyword" && confirmed)
}

pub fn is_own_act(source: &str, recorded_by_kind: &str, confirmed: bool) -> bool {
    if WRITTEN_SOURCES.contains(&source) || source == COOKIE_BANNER {
        return true;
    }
    source == "keyword" && (CHANNEL_HANDLERS.contains(&recorded_by_kind) || CHAT_WRITERS.contains(&recorded_by_kind) || confirmed)
}

pub const STARTED_TICKED: &str = "startedTicked";

fn untouched(e: &EntryRow) -> bool {
    e.evidence[STARTED_TICKED] == true && !e.evidence["confirmation"]["confirmedAt"].is_string()
}

fn own_act(e: &EntryRow) -> bool {
    !untouched(e) && is_own_act(&e.source, &e.recorded_by_kind, e.source == "keyword" && e.written)
}

pub const BY_NETWORK: &str = "network";

pub const COOKIE_BANNER: &str = "cookie-banner";
pub const AD_TRACKING: &str = "informational:ad-tracking";

pub const BOX_LEFT_EMPTY: &str = "box-left-empty";

fn yes_to_box(e: &EntryRow, w: &EntryRow, asked: &Asked<'_>) -> bool {
    let started = e.at > w.at && ((e.kind == "carrier-unblock" && same_channel("sms", asked.channel)) || (own_act(e) && consent_covers(e, asked.channel, CONVERSATION)));
    let here = e.recorded_in == w.recorded_in || e.kind == "carrier-unblock";
    here && !untouched(e) && e.destination_hash == w.destination_hash && (started || [Some(asked.purpose), w.purpose.as_deref()].into_iter().flatten().any(|p| consent_covers(e, asked.channel, p)))
}

pub fn stopped_by_box(entries: &[EntryRow], sub_account_id: &str, channel: &str) -> bool {
    let stands = |e: &EntryRow| {
        let asked = Asked { sub_account_id, channel, purpose: e.purpose.as_deref().unwrap_or_default(), informational_span: false };
        standing_withdrawal(entries, &asked).is_some_and(|w| w.source == BOX_LEFT_EMPTY)
    };
    entries.iter().any(|e| e.source == BOX_LEFT_EMPTY && stands(e))
}

fn by_network(e: &EntryRow) -> bool {
    e.source == BY_NETWORK && e.recorded_by_kind == "provider"
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntryRow {
    pub id: String,
    pub sending_business_id: String,
    pub recorded_in: Option<String>,
    pub contact_id: Option<String>,
    pub kept_id: Option<String>,
    pub moved: bool,
    pub elsewhere: bool,
    pub kind: String,
    pub destination: Option<Value>,
    pub destination_hash: String,
    pub channel: Option<String>,
    pub purpose: Option<String>,
    pub written: bool,
    pub awaiting_confirmation: bool,
    pub source: String,
    pub wording: Option<String>,
    pub wording_version: Option<String>,
    pub words: Option<String>,
    pub evidence: Value,
    pub note: Option<String>,
    pub at: i64,
    pub time_zone: String,
    pub recorded_at: i64,
    pub recorded_by_kind: String,
    pub recorded_by_id: String,
    pub copy_of: Option<String>,
    pub erased: bool,
}

impl EntryRow {
    fn of(row: &Row) -> Self {
        let destination = row.value("destination");
        Self {
            id: row.string("id"),
            sending_business_id: row.string("sending_business_id"),
            recorded_in: row.str("recorded_in"),
            contact_id: row.str("contact_id"),
            kept_id: row.str("kept_id"),
            moved: row.bool("moved") == Some(true),
            elsewhere: false,
            kind: row.string("kind"),
            destination: (!destination.is_null()).then_some(destination),
            destination_hash: row.string("destination_hash"),
            channel: row.str("channel"),
            purpose: row.str("purpose"),
            written: row.bool("written") == Some(true),
            awaiting_confirmation: row.bool("awaiting_confirmation") == Some(true),
            source: row.string("source"),
            wording: row.str("wording"),
            wording_version: row.str("wording_version"),
            words: row.str("words"),
            evidence: row.value("evidence"),
            note: row.str("note"),
            at: row.ms("at").unwrap_or(0),
            time_zone: row.string("time_zone"),
            recorded_at: row.ms("recorded_at").unwrap_or(0),
            recorded_by_kind: row.string("recorded_by_kind"),
            recorded_by_id: row.string("recorded_by_id"),
            copy_of: row.str("copy_of"),
            erased: row.bool("erased") == Some(true),
        }
    }

    pub fn written_in(&self, sub_account_id: &str) -> bool {
        self.recorded_in.as_deref() == Some(sub_account_id)
    }

    pub fn read_in(self, sub_account_id: &str, known: &HashMap<String, Value>) -> Self {
        if self.erased || self.written_in(sub_account_id) {
            return self;
        }
        Self { contact_id: None, destination: known.get(&self.destination_hash).cloned(), ..self }
    }

    pub fn dest(&self) -> Option<Dest> {
        self.destination.as_ref().and_then(Dest::of)
    }

    pub fn act(&self) -> &str {
        self.copy_of.as_deref().unwrap_or(&self.id)
    }

    pub fn said_by_another(&self, contact_id: &str) -> bool {
        self.told() && self.kept_id.as_deref().is_some_and(|kept| kept != contact_id)
    }

    pub fn told(&self) -> bool {
        self.kind == "withdrawal" && (self.channel.is_none() || TOLD.contains(&self.source.as_str()))
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "sending_business_id": self.sending_business_id,
            "recorded_in": self.recorded_in,
            "contact_id": self.contact_id,
            "kind": self.kind,
            "destination": self.destination,
            "destination_hash": self.destination_hash,
            "channel": self.channel,
            "purpose": self.purpose,
            "written": self.written,
            "awaiting_confirmation": self.awaiting_confirmation,
            "source": self.source,
            "wording": self.wording,
            "wording_version": self.wording_version,
            "words": self.words,
            "evidence": self.evidence,
            "note": self.note,
            "at": iso_ms(self.at),
            "time_zone": self.time_zone,
            "recorded_at": iso_ms(self.recorded_at),
            "recorded_by_kind": self.recorded_by_kind,
            "recorded_by_id": self.recorded_by_id,
            "copy_of": self.copy_of,
            "erased": self.erased,
        })
    }
}

pub const UNDONE: [&str; 2] = ["import-undone", "opt-out-undone"];

pub const ENTRY_COLUMNS: &str = "e.id, e.sending_business_id, e.recorded_in, e.contact_id, CASE WHEN b.standing IS DISTINCT FROM false THEN e.kind WHEN e.source = 'import' THEN 'import-undone' ELSE 'opt-out-undone' END AS kind, e.destination, e.destination_hash, e.channel, e.purpose,
  (e.written OR (c.entry_id IS NOT NULL AND e.source IN ('web-form', 'signed-form', 'keyword'))) AS written,
  (e.awaiting_confirmation AND c.entry_id IS NULL) AS awaiting_confirmation,
  e.source, e.wording, e.wording_version, e.words,
  CASE WHEN c.entry_id IS NULL THEN e.evidence
       ELSE jsonb_set(e.evidence, '{confirmation}', coalesce(nullif(e.evidence->'confirmation', 'null'::jsonb), '{}'::jsonb)
         || jsonb_build_object('confirmedAt', to_char(c.confirmed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), 'reply', c.reply)) END AS evidence,
  e.note, e.at, e.time_zone, e.recorded_at, e.recorded_by_kind, e.recorded_by_id, e.copy_of, e.erased";

const KEPT: &str = "public.contact_kept(e.recorded_in, e.account_id, e.contact_id) AS kept_id,
  (e.kind = 'withdrawal' AND EXISTS (SELECT 1 FROM contact_values v JOIN records r ON r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.id = v.contact_id
     WHERE v.sub_account_id = e.recorded_in AND v.account_id = e.account_id AND v.kind = CASE WHEN e.destination ? 'phone' THEN 'phone' WHEN e.destination ? 'email' THEN 'email' ELSE 'handle' END
       AND v.value = coalesce(e.destination->>'phone', e.destination->>'email', replace(e.destination->'handle'->>'channel', ':', '-') || ':' || (e.destination->'handle'->>'value')) AND v.contact_id <> e.contact_id AND r.deleted_at IS NULL)) AS moved";

pub const ENTRY_FROM: &str = "consent_entries e LEFT JOIN consent_confirmations c ON c.account_id = e.account_id AND c.entry_id = e.id
  LEFT JOIN LATERAL (SELECT u.standing FROM consent_import_undos u WHERE u.account_id = e.account_id AND u.entry_id = e.id ORDER BY u.recorded_at DESC LIMIT 1) b ON e.kind = 'withdrawal'";

pub fn hash_of(key: &str, destination: &Dest) -> String {
    let text = match destination {
        Dest::Phone(phone) => format!("phone:{phone}"),
        Dest::Email(email) => format!("email:{}", normalise_email(email).unwrap_or_else(|| email.clone())),
        Dest::Handle { channel, value } => format!("handle:{}:{value}", channel_of(channel).same),
    };
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_bytes()).unwrap_or_else(|_| unreachable!());
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn rehash_marked(platform: &Platform, key: &str) -> Result<(), Error> {
    let db = Database::borrow(&platform.database.migrator).await?;
    loop {
        let found = db.query("SELECT account_id, id, destination FROM consent_entries WHERE rehash LIMIT 500", &[]).await?;
        if found.is_empty() {
            return Ok(());
        }
        for row in found {
            let account_id = row.string("account_id");
            let id = row.string("id");
            let destination = row.value("destination");
            let email = destination.as_object().filter(|d| d.contains_key("email")).map(|d| d.get("email").cloned().unwrap_or(Value::Null));
            let Some(email) = email else {
                db.query(
                    "UPDATE consent_entries SET rehash = false WHERE account_id = $1 AND id = $2 AND destination IS NOT DISTINCT FROM $3::jsonb",
                    &[text(&account_id), text(&id), if destination.is_null() { Param::Null } else { Param::json(&destination) }],
                )
                .await?;
                continue;
            };
            let given = email.as_str().unwrap_or_default().to_owned();
            let normalised = normalise_email(&given).unwrap_or_else(|| given.clone());
            let mut next = destination.as_object().cloned().unwrap_or_default();
            next.insert("email".to_owned(), Value::String(normalised.clone()));
            db.query(
                "UPDATE consent_entries SET rehash = false, destination = $4::jsonb, destination_hash = $5 WHERE account_id = $1 AND id = $2 AND destination = $3::jsonb",
                &[text(&account_id), text(&id), Param::json(&destination), Param::json(&Value::Object(next)), text(hash_of(key, &Dest::Email(normalised)))],
            )
            .await?;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub hashes: Vec<String>,
    pub contact_id: Option<String>,
    pub to: Option<(Dest, String)>,
    pub reaches: HashMap<String, Reach>,
}

const TOLD: [&str; 3] = ["written", "spoken", "staff-request"];

pub fn stops_person(channel: &str) -> bool {
    channel_of(channel).reach != Reach::Email && channel != "live-chat"
}

impl Match {
    fn seen(&self, e: EntryRow) -> Option<EntryRow> {
        let Some((to, hash)) = &self.to else { return Some(e) };
        let kind = e.dest().map(|d| d.reach()).or_else(|| self.reaches.get(&e.destination_hash).filter(|_| e.kind == "withdrawal").copied());
        let another = e.destination_hash != *hash && kind.is_none_or(|kind| kind == to.reach());
        if !another || e.told() {
            return Some(e);
        }
        let marketing = e.kind == "withdrawal" && e.purpose.as_deref().is_none_or(|p| p == "marketing") && e.channel.as_deref().is_some_and(stops_person);
        let theirs = self.hashes.contains(&e.destination_hash) || !e.moved;
        (marketing && theirs).then_some(EntryRow { elsewhere: true, ..e })
    }

    fn told_apart(&self, entries: Vec<EntryRow>) -> Vec<EntryRow> {
        let (Some(me), Some((_, to))) = (&self.contact_id, &self.to) else { return entries };
        let told = |mut e: EntryRow| {
            if e.kind == "withdrawal" && e.source == "import" && e.destination_hash != *to && e.kept_id.as_ref().is_some_and(|c| c != me) {
                e.purpose = Some("marketing".to_owned());
            }
            e
        };
        entries.into_iter().map(told).collect()
    }
}

pub fn person_match(key: &str, contact: Option<&ContactInfo>, destination: Option<&Dest>, contact_id: Option<String>) -> Match {
    let own = contact.map(|c| destinations_of(c, None)).unwrap_or_default();
    let reaches: IndexMap<String, Reach> = destination.into_iter().chain(own.iter().filter(|d| !d.is_chat())).map(|d| (hash_of(key, d), d.reach())).collect();
    Match { hashes: reaches.keys().cloned().collect(), contact_id, to: destination.map(|d| (d.clone(), hash_of(key, d))), reaches: reaches.into_iter().collect() }
}

pub fn no_evidence() -> Map<String, Value> {
    let mut out = Map::new();
    for key in ["pageUrl", "ipAddress", "userAgent", "reply", "recordingFileId", "confirmation"] {
        out.insert(key.to_owned(), Value::Null);
    }
    out
}

fn with_no_evidence(evidence: &Value) -> Value {
    let mut out = no_evidence();
    if let Value::Object(given) = evidence {
        for (key, value) in given {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

fn bare_evidence(evidence: &Value) -> Value {
    let mut out = no_evidence();
    let confirmation = evidence.get("confirmation").filter(|c| madops_base::js::truthy(c));
    if let Some(confirmation) = confirmation {
        let mut c = confirmation.as_object().cloned().unwrap_or_default();
        c.insert("reply".to_owned(), Value::Null);
        out.insert("confirmation".to_owned(), Value::Object(c));
    }
    Value::Object(out)
}

pub fn entry_out(row: &EntryRow, sub_account_id: &str) -> Value {
    let erased = row.erased;
    let own = !erased && row.written_in(sub_account_id);
    let evidence = with_no_evidence(&row.evidence);
    json!({
        "id": row.id,
        "kind": row.kind,
        "sendingBusinessId": row.sending_business_id,
        "contactId": row.contact_id.as_ref().filter(|_| own),
        "destination": if erased { Value::Null } else { row.destination.clone().unwrap_or(Value::Null) },
        "destinationHash": row.destination_hash,
        "channel": row.channel,
        "purpose": row.purpose,
        "written": row.written,
        "awaitingConfirmation": row.awaiting_confirmation,
        "source": row.source,
        "wording": row.wording,
        "wordingVersion": row.wording_version,
        "words": row.words.as_ref().filter(|_| own),
        "evidence": if own { evidence } else { bare_evidence(&evidence) },
        "note": row.note.as_ref().filter(|_| own),
        "at": { "at": iso_ms(row.at), "timeZone": row.time_zone },
        "recordedAt": iso_ms(row.recorded_at),
        "recordedBy": { "kind": row.recorded_by_kind, "id": row.recorded_by_id },
        "erased": erased,
    })
}

pub struct LedgerSight {
    pub hidden: HiddenAddresses,
    pub seen: IndexSet<String>,
}

fn hidden_to(destination: &Value, hidden: &HiddenAddresses) -> bool {
    match destination.as_object() {
        None => false,
        Some(d) => (d.contains_key("phone") && hidden.phone) || (d.contains_key("email") && hidden.email),
    }
}

fn seen_contact(value: &Value, sight: &LedgerSight) -> Value {
    match value.get("contactId").and_then(Value::as_str) {
        Some(id) if sight.seen.contains(id) => Value::String(id.to_owned()),
        _ => Value::Null,
    }
}

pub fn entry_seen(entry: &Value, sight: &LedgerSight) -> Value {
    let mut out = entry.clone();
    let contact_id = seen_contact(entry, sight);
    let hidden = hidden_to(entry.get("destination").unwrap_or(&Value::Null), &sight.hidden);
    if let Value::Object(map) = &mut out {
        map.insert("contactId".to_owned(), contact_id);
        if hidden {
            map.insert("destination".to_owned(), Value::Null);
            let bare = bare_evidence(map.get("evidence").unwrap_or(&Value::Null));
            map.insert("evidence".to_owned(), bare);
        }
    }
    out
}

pub fn state_seen(state: &Value, sight: &LedgerSight) -> Value {
    let mut out = state.clone();
    let contact_id = seen_contact(state, sight);
    let hidden = hidden_to(state.get("destination").unwrap_or(&Value::Null), &sight.hidden);
    if let Value::Object(map) = &mut out {
        map.insert("contactId".to_owned(), contact_id);
        if hidden {
            map.insert("destination".to_owned(), Value::Null);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewEntry {
    pub id: String,
    pub account_id: String,
    pub sending_business_id: String,
    pub recorded_in: Option<String>,
    pub contact_id: Option<String>,
    pub kind: String,
    pub destination: Dest,
    pub hash: String,
    pub channel: Option<String>,
    pub purpose: Option<String>,
    pub written: bool,
    pub awaiting_confirmation: bool,
    pub source: String,
    pub wording: Option<String>,
    pub wording_version: Option<String>,
    pub words: Option<String>,
    pub evidence: Value,
    pub note: Option<String>,
    pub at: String,
    pub time_zone: String,
    pub recorded_by: (String, String),
    pub copy_of: Option<String>,
}

pub async fn append_entry(db: &Db, e: &NewEntry) -> Result<(), Error> {
    db.query(
        "INSERT INTO consent_entries (account_id, id, sending_business_id, recorded_in, contact_id, kind, destination, destination_hash, channel, purpose,
       written, awaiting_confirmation, source, wording, wording_version, words, evidence, note, at, time_zone, recorded_by_kind, recorded_by_id, copy_of)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)",
        &[
            text(&e.account_id),
            text(&e.id),
            text(&e.sending_business_id),
            Param::from(e.recorded_in.as_deref()),
            Param::from(e.contact_id.as_deref()),
            text(&e.kind),
            Param::json(&e.destination.to_json()),
            text(&e.hash),
            Param::from(e.channel.as_deref()),
            Param::from(e.purpose.as_deref()),
            Param::from(e.written),
            Param::from(e.awaiting_confirmation),
            text(&e.source),
            Param::from(e.wording.as_deref()),
            Param::from(e.wording_version.as_deref()),
            Param::from(e.words.as_deref()),
            Param::json(&e.evidence),
            Param::from(e.note.as_deref()),
            text(&e.at),
            text(&e.time_zone),
            text(&e.recorded_by.0),
            text(&e.recorded_by.1),
            Param::from(e.copy_of.as_deref()),
        ],
    )
    .await?;
    Ok(())
}

pub async fn load_entry(db: &Db, account_id: &str, id: &str) -> Result<Option<EntryRow>, Error> {
    let sql = format!("SELECT {ENTRY_COLUMNS} FROM {ENTRY_FROM} WHERE e.account_id = $1 AND e.id = $2");
    Ok(rows(db, &sql, &[text(account_id), text(id)]).await?.first().map(EntryRow::of))
}

const SUPPRESSION: [&str; 3] = ["withdrawal", "carrier-block", "carrier-unblock"];

pub async fn entries_to_carry(db: &Db, account_id: &str, sub_account_id: &str, from_id: &str, to_id: &str) -> Result<Vec<EntryRow>, Error> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS} FROM {ENTRY_FROM}
     WHERE e.account_id = $1 AND e.sending_business_id = $2 AND (e.recorded_in = $3 OR e.kind = ANY ($5::text[])) AND b.standing IS DISTINCT FROM false
       AND NOT EXISTS (SELECT 1 FROM consent_entries t WHERE t.account_id = e.account_id AND t.sending_business_id = $4
                         AND (t.id = coalesce(e.copy_of, e.id) OR t.copy_of = coalesce(e.copy_of, e.id))
                         AND (t.destination IS NOT NULL OR e.destination IS NULL OR e.recorded_in IS DISTINCT FROM $3))
     ORDER BY e.at, e.recorded_at, e.id"
    );
    let found = rows(db, &sql, &[text(account_id), text(from_id), text(sub_account_id), text(to_id), Param::array(&SUPPRESSION)]).await?;
    Ok(found.iter().map(EntryRow::of).collect())
}

pub async fn append_copies(db: &Db, account_id: &str, sub_account_id: &str, business_id: &str, entries: &[EntryRow]) -> Result<(), Error> {
    for batch in entries.chunks(500) {
        let copies: Vec<Value> = batch
            .iter()
            .map(|e| {
                let mut row = e.to_json();
                row["id"] = Value::String(new_id());
                row["copy_of"] = Value::String(e.copy_of.clone().unwrap_or_else(|| e.id.clone()));
                if e.recorded_in.as_deref() != Some(sub_account_id) {
                    for key in ["contact_id", "destination", "words", "note"] {
                        row[key] = Value::Null;
                    }
                    row["evidence"] = json!({});
                }
                row
            })
            .collect();
        db.query(
            "INSERT INTO consent_entries (account_id, id, sending_business_id, recorded_in, contact_id, kind, destination, destination_hash, channel, purpose,
         written, awaiting_confirmation, source, wording, wording_version, words, evidence, note, at, time_zone,
         recorded_at, recorded_by_kind, recorded_by_id, copy_of, erased)
       SELECT $1, r.id, $2, r.recorded_in, r.contact_id, r.kind, r.destination, r.destination_hash, r.channel, r.purpose,
         r.written, r.awaiting_confirmation, r.source, r.wording, r.wording_version, r.words, r.evidence, r.note, r.at, r.time_zone,
         r.recorded_at, r.recorded_by_kind, r.recorded_by_id, r.copy_of, r.erased
       FROM jsonb_to_recordset($3::jsonb) AS r(id uuid, recorded_in uuid, contact_id uuid, kind text, destination jsonb, destination_hash text, channel text, purpose text,
         written boolean, awaiting_confirmation boolean, source text, wording text, wording_version text, words text,
         evidence jsonb, note text, at timestamptz, time_zone text, recorded_at timestamptz, recorded_by_kind text, recorded_by_id text, copy_of uuid, erased boolean)",
            &[text(account_id), text(business_id), Param::json(&Value::Array(copies))],
        )
        .await?;
    }
    Ok(())
}

pub async fn entries_for(db: &Db, account_id: &str, business_id: &str, found: &Match, until: Option<&str>) -> Result<Vec<EntryRow>, Error> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}, {KEPT} FROM {ENTRY_FROM}
     WHERE e.account_id = $1 AND e.sending_business_id = $2 AND (e.destination_hash = ANY ($3::text[]) OR ($4::uuid IS NOT NULL AND e.contact_id = $4))
       AND ($5::timestamptz IS NULL OR e.at <= $5)
     ORDER BY e.at, e.recorded_at, e.id"
    );
    let params = [text(account_id), text(business_id), Param::array(&found.hashes), Param::from(found.contact_id.as_deref()), Param::from(until)];
    Ok(found.told_apart(rows(db, &sql, &params).await?.iter().filter_map(|row| found.seen(EntryRow::of(row))).collect()))
}

pub async fn contact_entries(db: &Db, account_id: &str, contact_id: &str, hash: Option<&str>, reach: Option<(&str, &[String])>) -> Result<Vec<EntryRow>, Error> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}, {KEPT} FROM {ENTRY_FROM} WHERE e.account_id = $1
       AND (e.contact_id = $2 OR (e.sending_business_id = $4 AND e.destination_hash = ANY ($5::text[])))
       AND ($3::text IS NULL OR e.destination_hash = $3) ORDER BY e.at, e.recorded_at, e.id"
    );
    let hashes: &[String] = reach.map_or(&[], |(_, hashes)| hashes);
    let params = [text(account_id), text(contact_id), Param::from(hash), Param::from(reach.map(|(business, _)| business)), Param::array(hashes)];
    let found: Vec<EntryRow> = rows(db, &sql, &params).await?.iter().map(EntryRow::of).collect();
    let originals: IndexSet<String> = found.iter().filter(|e| e.copy_of.is_none()).map(|e| e.id.clone()).collect();
    let mut seen: IndexSet<String> = IndexSet::new();
    Ok(found
        .into_iter()
        .filter(|e| {
            let root = e.copy_of.clone().unwrap_or_else(|| e.id.clone());
            if (e.copy_of.is_some() && originals.contains(&root)) || seen.contains(&root) {
                return false;
            }
            seen.insert(root);
            true
        })
        .collect())
}

pub async fn email_opt_outs(db: &Db, place: &SubPlace, business_id: &str, asked_for: Option<&HashMap<String, Value>>) -> Result<Vec<EntryRow>, Error> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS} FROM {ENTRY_FROM}
     WHERE e.account_id = $1 AND e.sending_business_id = $2 AND (e.destination ? 'email' OR (e.destination IS NULL AND NOT e.erased)) AND ($3::text[] IS NULL OR e.destination_hash = ANY ($3))
       AND e.destination_hash IN (SELECT w.destination_hash FROM consent_entries w WHERE w.account_id = $1 AND w.sending_business_id = $2 AND w.kind = 'withdrawal')
     ORDER BY e.at, e.recorded_at, e.id"
    );
    let nothing = HashMap::new();
    let known = asked_for.unwrap_or(&nothing);
    let hashes = asked_for.map_or(Param::Null, |known| Param::array(&known.keys().cloned().collect::<Vec<_>>()));
    let mut by_address: IndexMap<String, (bool, Vec<EntryRow>)> = IndexMap::new();
    for entry in rows(db, &sql, &[text(&place.account_id), text(business_id), hashes]).await?.iter().map(EntryRow::of) {
        let (email, entries) = by_address.entry(entry.destination_hash.clone()).or_default();
        *email |= asked_for.is_some() || entry.destination.is_some() || entry.channel.as_deref() == Some("email");
        entries.push(entry.read_in(&place.sub_account_id, known));
    }
    let asked = Asked { sub_account_id: &place.sub_account_id, channel: "email", purpose: "marketing", informational_span: false };
    let standing = by_address.values().filter(|(email, _)| *email).filter_map(|(_, entries)| {
        let destination = entries.iter().find_map(|e| e.destination.clone());
        standing_withdrawal(entries, &asked).map(|e| EntryRow { destination, ..e.clone() })
    });
    Ok(standing.collect())
}

pub async fn import_undone(db: &Db, account_id: &str, entry_ids: &[String], standing: bool, by: &Value) -> Result<u64, Error> {
    let ids = Param::array(entry_ids);
    let written = db
        .query(
            "INSERT INTO consent_import_undos (account_id, entry_id, sending_business_id, standing, recorded_by_kind, recorded_by_id)
       SELECT e.account_id, e.id, e.sending_business_id, $3, $4, $5 FROM consent_entries e
        WHERE e.account_id = $1 AND e.kind = 'withdrawal' AND e.source = 'import' AND (e.id = ANY ($2::uuid[]) OR e.copy_of = ANY ($2::uuid[]))
     RETURNING id",
            &[text(account_id), ids, Param::from(standing), Param::from(&by["kind"]), Param::from(&by["id"])],
        )
        .await?;
    Ok(written.len() as u64)
}

pub fn staff_may_undo(e: &EntryRow, entries: &[EntryRow]) -> bool {
    let by_text = e.channel.as_deref().is_some_and(|c| same_channel(c, "sms")) && (e.elsewhere || carrier_block(entries, &e.destination_hash).is_some());
    e.kind == "withdrawal" && !["complaint", BY_NETWORK, "cookie-banner"].contains(&e.source.as_str()) && !by_text
}

pub async fn undoable(db: &Db, place: &SubPlace, business_id: &str, key: &str, contact: &ContactInfo) -> Result<Vec<EntryRow>, Error> {
    let own = person_match(key, Some(contact), None, Some(contact.id.clone()));
    let entries = entries_for(db, &place.account_id, business_id, &own, None).await?;
    let ours = |e: &EntryRow| (!e.moved || own.hashes.contains(&e.destination_hash)) && (e.source != BOX_LEFT_EMPTY || e.recorded_in.as_deref() == Some(place.sub_account_id.as_str()));
    Ok(entries.iter().filter(|e| staff_may_undo(e, &entries) && ours(e) && !e.said_by_another(&contact.id)).cloned().collect())
}

pub async fn opt_outs_undone(db: &Db, account_id: &str, entries: &[EntryRow], by: &Value) -> Result<(), Error> {
    let ids: Vec<&String> = entries.iter().map(|e| &e.id).collect();
    db.query(
        "INSERT INTO consent_import_undos (account_id, entry_id, sending_business_id, standing, recorded_by_kind, recorded_by_id)
       SELECT e.account_id, e.id, e.sending_business_id, false, $3, $4 FROM consent_entries e WHERE e.account_id = $1 AND e.id = ANY ($2::uuid[])",
        &[text(account_id), Param::array(&ids), Param::from(&by["kind"]), Param::from(&by["id"])],
    )
    .await?;
    Ok(())
}

pub struct Asked<'a> {
    pub sub_account_id: &'a str,
    pub channel: &'a str,
    pub purpose: &'a str,
    pub informational_span: bool,
}

pub fn withdrawal_covers(channel: Option<&str>, purpose: Option<&str>, source: &str, asked: &Asked<'_>) -> bool {
    let written = |c: &str| channel_of(c).reach == Reach::Phone && c != "call";
    let named = channel.is_none_or(|c| same_channel(c, asked.channel) || (asked.purpose == "marketing" && written(c) && written(asked.channel)));
    if source == BOX_LEFT_EMPTY {
        let asks = purpose == Some(asked.purpose) || (purpose == Some("informational:appointments") && asked.purpose == "informational:bookings");
        return asks && channel.is_some_and(|c| same_channel(c, asked.channel));
    }
    let Some(purpose) = purpose else {
        if source == "import" && asked.purpose == "informational:ad-tracking" {
            return false;
        }
        return named || (source != "import" && asked.purpose != "marketing" && asked.informational_span);
    };
    if purpose != asked.purpose {
        return false;
    }
    named || (purpose != "marketing" && asked.informational_span)
}

pub fn consent_covers(e: &EntryRow, channel: &str, purpose: &str) -> bool {
    if e.kind != "consent" || e.awaiting_confirmation {
        return false;
    }
    e.channel.as_deref().is_some_and(|c| same_channel(c, channel)) && e.purpose.as_deref() == Some(purpose)
}

fn covers_withdrawal(e: &EntryRow, asked: &Asked<'_>) -> bool {
    let ours = e.source != BOX_LEFT_EMPTY || e.recorded_in.as_deref() == Some(asked.sub_account_id);
    ours && (!e.elsewhere || asked.purpose == "marketing") && withdrawal_covers(e.channel.as_deref(), e.purpose.as_deref(), &e.source, asked)
}

pub fn standing_withdrawal<'a, E: Borrow<EntryRow>>(entries: &'a [E], asked: &Asked<'_>) -> Option<&'a EntryRow> {
    let all = || entries.iter().map(Borrow::<EntryRow>::borrow);
    let lifted = |w: &EntryRow| all().any(|e| if w.source == BOX_LEFT_EMPTY { yes_to_box(e, w, asked) } else { e.at > w.at && consent_covers(e, asked.channel, asked.purpose) && (own_act(e) || (by_network(w) && by_network(e))) });
    all().filter(|e| e.kind == "withdrawal" && covers_withdrawal(e, asked) && !lifted(e)).max_by_key(|e| e.source != BOX_LEFT_EMPTY)
}

pub const CONVERSATION: &str = "informational:conversation";

const ASKED_TO_STOP: [&str; 5] = ["keyword", "written", "spoken", "email-reply", "complaint"];

pub fn stopped_ai<'a>(entries: &'a [EntryRow], channel: &str, purpose: &str) -> Option<&'a EntryRow> {
    let renews = [purpose, "marketing", CONVERSATION];
    let mut stop = None;
    for e in entries.iter().filter(|e| !e.elsewhere && e.channel.as_deref().is_none_or(|c| same_channel(c, channel))) {
        let asked = e.purpose.as_deref();
        match e.kind.as_str() {
            "withdrawal" if matches!(asked, None | Some(CONVERSATION)) || (asked == Some("marketing") && ASKED_TO_STOP.contains(&e.source.as_str())) => stop = Some(e),
            "carrier-unblock" => stop = None,
            "consent" if !e.awaiting_confirmation && own_act(e) && asked.is_some_and(|p| renews.contains(&p)) => stop = None,
            _ => {}
        }
    }
    stop
}

pub fn carrier_block<'a>(entries: &'a [EntryRow], hash: &str) -> Option<&'a EntryRow> {
    let mut state = None;
    for e in entries {
        if e.destination_hash != hash {
            continue;
        }
        if e.kind == "carrier-block" {
            state = Some(e);
        }
        if e.kind == "carrier-unblock" {
            state = None;
        }
    }
    state
}

pub fn states_of(entries: &[EntryRow], held: &[String], sub_account_id: &str, business_id: &str, at: i64, informational_span: bool) -> Vec<Value> {
    let mut by_destination: IndexMap<&str, Vec<&EntryRow>> = IndexMap::new();
    for e in entries.iter().filter(|e| e.at <= at && e.destination.is_some() && !e.erased) {
        by_destination.entry(e.destination_hash.as_str()).or_default().push(e);
    }
    let mut out = Vec::new();
    for (hash, group) in &by_destination {
        let Some(raw) = group.first().and_then(|e| e.destination.clone()) else { continue };
        let Some(destination) = Dest::of(&raw) else { continue };
        let here = Match { hashes: held.to_vec(), to: Some((destination.clone(), (*hash).to_owned())), ..Match::default() };
        let stops: Vec<EntryRow> =
            entries.iter().filter(|e| e.at <= at).filter_map(|e| if e.destination_hash == *hash { Some(e.clone()) } else { here.seen(e.clone()).filter(|e| e.kind == "withdrawal") }).collect();
        let mut channels: IndexSet<String> = match &destination {
            Dest::Handle { channel, .. } => [channel_of(channel).same].into_iter().collect(),
            Dest::Phone(_) => channels_reaching(Reach::Phone).into_iter().collect(),
            Dest::Email(_) => channels_reaching(Reach::Email).into_iter().collect(),
        };
        let mut purposes: IndexSet<String> = IndexSet::new();
        for e in group {
            let counted = e.kind == "consent" || e.kind == "withdrawal";
            if let Some(channel) = e.channel.as_deref().filter(|c| counted && !c.is_empty()) {
                channels.insert(channel_of(channel).same);
            }
            if let Some(purpose) = e.purpose.as_deref().filter(|p| counted && !p.is_empty()) {
                purposes.insert(purpose.to_owned());
            }
            if e.kind == "withdrawal" && e.purpose.is_none() {
                purposes.insert("marketing".to_owned());
            }
        }
        for purpose in &purposes {
            for channel in &channels {
                let asked = Asked { sub_account_id, channel, purpose, informational_span };
                let withdrawn = standing_withdrawal(&stops, &asked);
                let status = if withdrawn.is_some() { "withdrawn" } else { "granted" };
                let Some(decided) = withdrawn.or_else(|| group.iter().copied().rfind(|e| consent_covers(e, channel, purpose))) else { continue };
                out.push(json!({
                    "contactId": decided.contact_id,
                    "destination": raw,
                    "channel": channel,
                    "purpose": purpose,
                    "sendingBusinessId": business_id,
                    "status": status,
                    "since": iso_ms(decided.at),
                    "source": decided.source,
                }));
            }
        }
    }
    out
}

pub const CONFIRMATION_REQUESTED: &str = "consent.confirmation.requested";

pub fn confirmation_subject(business: &str) -> String {
    format!("{business}: confirm you want to hear from us")
}

pub async fn confirm_entry(ctx: &Ctx, db: &Db, account_id: &str, waiting: &EntryRow, channel: &str, reply: &str, at: &str) -> Result<(), Error> {
    let by = principal_of(ctx);
    db.query(
        "INSERT INTO consent_confirmations (account_id, entry_id, sending_business_id, reply, confirmed_at, recorded_by_kind, recorded_by_id) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        &[text(account_id), text(&waiting.id), text(&waiting.sending_business_id), text(reply), text(at), Param::from(&by["kind"]), Param::from(&by["id"])],
    )
    .await?;
    ctx.activity.change(ChangeLine::new(
        "consent-confirmation",
        &waiting.id,
        None,
        Some(json_object(&json!({ "entryId": waiting.id, "sendingBusinessId": waiting.sending_business_id, "channel": channel, "confirmedAt": at }))),
        None,
        1,
    ));
    let mut event = BusinessEventInput::new(
        "consent.confirmed",
        json_object(&json!({ "entryId": waiting.id, "channel": channel, "purpose": waiting.purpose, "sendingBusinessId": waiting.sending_business_id })),
    );
    if let Some(contact_id) = waiting.contact_id.as_deref().filter(|c| !c.is_empty()) {
        event.record_kind = Some("contact".to_owned());
        event.record_id = Some(contact_id.to_owned());
    }
    ctx.activity.event(event);
    Ok(())
}

pub async fn entries_for_many(db: &Db, account_id: &str, business_id: &str, matches: &[Match], until: Option<&str>) -> Result<Vec<Vec<EntryRow>>, Error> {
    let hashes: IndexSet<&String> = matches.iter().flat_map(|m| m.hashes.iter()).collect();
    let contact_ids: IndexSet<&String> = matches.iter().filter_map(|m| m.contact_id.as_ref()).collect();
    if hashes.is_empty() && contact_ids.is_empty() {
        return Ok(matches.iter().map(|_| Vec::new()).collect());
    }
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}, {KEPT} FROM {ENTRY_FROM}
     WHERE e.account_id = $1 AND e.sending_business_id = $2 AND (e.destination_hash = ANY ($3::text[]) OR e.contact_id = ANY ($4::uuid[]))
       AND ($5::timestamptz IS NULL OR e.at <= $5)
     ORDER BY e.at, e.recorded_at, e.id"
    );
    let hashes: Vec<&String> = hashes.into_iter().collect();
    let contact_ids: Vec<&String> = contact_ids.into_iter().collect();
    let all: Vec<EntryRow> = rows(db, &sql, &[text(account_id), text(business_id), Param::array(&hashes), Param::array(&contact_ids), Param::from(until)]).await?.iter().map(EntryRow::of).collect();
    Ok(matches
        .iter()
        .map(|m| all.iter().filter(|e| m.hashes.contains(&e.destination_hash) || m.contact_id.as_ref().is_some_and(|c| e.contact_id.as_ref() == Some(c))).filter_map(|e| m.seen(e.clone())).collect::<Vec<_>>())
        .zip(matches)
        .map(|(entries, m)| m.told_apart(entries))
        .collect())
}
