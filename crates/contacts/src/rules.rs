// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::record::{ContactValueKind, Place, RecordUndoTarget, Restored, can_see, derived_id, find_records, invalid, lock_contact_values, one, rows, text};
use madops_base::tenant::{INTERNAL_AGENTS, acting_user_of};
use madops_base::tool::{RoleAction, SensitiveKind};
use serde_json::{Value, json};

use crate::store::{load_rows, name_of};
use crate::values::ValueKind;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub id: String,
    pub duplicates: String,
    pub match_first: String,
    pub version: i64,
}

pub fn settings_id(place: &Place) -> String {
    derived_id(&["contact-settings", &place.account_id, &place.sub_account_id])
}

pub async fn load_settings(db: &Db, place: &Place, lock: bool) -> Result<Settings, Error> {
    if lock {
        db.query(
            "INSERT INTO contact_settings (sub_account_id, account_id, id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), text(settings_id(place))],
        )
        .await?;
    }
    let row = one(
        db,
        &format!("SELECT id, duplicates, match_first, version FROM contact_settings WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(match row {
        Some(row) => Settings { id: row.string("id"), duplicates: row.string("duplicates"), match_first: row.string("match_first"), version: row.i64("version").unwrap_or(0) },
        None => Settings { id: settings_id(place), duplicates: "allowed".into(), match_first: "email".into(), version: 0 },
    })
}

pub const SETTINGS_KIND: &str = "contact-settings";

pub fn settings_out(s: &Settings) -> Value {
    json!({ "duplicates": s.duplicates, "matchFirst": s.match_first })
}

pub async fn write_settings(db: &Db, place: &Place, duplicates: &str, match_first: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE contact_settings SET duplicates = $3, match_first = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), text(duplicates), text(match_first)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct SettingsUndo;

#[async_trait]
impl RecordUndoTarget for SettingsUndo {
    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("contacts".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        Ok(Some(load_settings(db, place, true).await?.version))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let pick = |key: &str, or: &'static str| state.get(key).filter(|v| !v.is_null()).and_then(Value::as_str).unwrap_or(or).to_owned();
        Ok(Restored { version: write_settings(db, place, &pick("duplicates", "allowed"), &pick("matchFirst", "email")).await?, ..Restored::default() })
    }
}

pub fn log_settings(ctx: &Ctx, before: &Settings, after: &Settings) {
    ctx.activity.change(ChangeLine::new(
        SETTINGS_KIND,
        &before.id,
        settings_out(before).as_object().cloned(),
        settings_out(after).as_object().cloned(),
        Some(before.version),
        after.version,
    ));
}

fn value_kind(kind: ValueKind) -> ContactValueKind {
    match kind {
        ValueKind::Email => ContactValueKind::Email,
        ValueKind::Phone => ContactValueKind::Phone,
    }
}

pub async fn lock_values(db: &Db, place: &Place, values: &[(ValueKind, String)]) -> Result<(), Error> {
    let values: Vec<(ContactValueKind, String)> = values.iter().map(|(kind, value)| (value_kind(*kind), value.clone())).collect();
    lock_contact_values(db, place, &values).await
}

pub async fn lock_keyed(db: &Db, place: &Place, values: &[(&str, String)]) -> Result<(), Error> {
    let values: Vec<(ContactValueKind, String)> = values
        .iter()
        .map(|(kind, value)| {
            let kind = match *kind {
                "email" => ContactValueKind::Email,
                "phone" => ContactValueKind::Phone,
                _ => ContactValueKind::Handle,
            };
            (kind, value.clone())
        })
        .collect();
    lock_contact_values(db, place, &values).await
}

pub async fn lock_all_values(db: &Db, place: &Place) -> Result<(), Error> {
    madops_base::record::lock_all_contact_values(db, place).await
}

pub async fn holders(db: &Db, place: &Place, values: &[(&str, String)], except: &[String], before_call: bool) -> Result<IndexMap<String, Vec<String>>, Error> {
    let mut out: IndexMap<String, Vec<String>> = IndexMap::new();
    if values.is_empty() {
        return Ok(out);
    }
    if values.len() > 10 {
        return holders_of_many(db, place, values, except, before_call).await;
    }
    let asked: Vec<Value> = values.iter().map(|(kind, value)| json!({ "kind": kind, "value": value })).collect();
    let found = rows(
        db,
        &format!(
            "SELECT x.kind, x.value, v.contact_id FROM jsonb_to_recordset($3::jsonb) AS x(kind text, value text)
     CROSS JOIN LATERAL (
       SELECT v.contact_id FROM contact_values v
       WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.kind = x.kind AND v.value = x.value AND NOT (v.contact_id = ANY ($4::uuid[])) OFFSET 0
     ) v
     CROSS JOIN LATERAL (
       SELECT r.created_at FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2 AND r.id = v.contact_id AND r.deleted_at IS NULL{} OFFSET 0
     ) r
     ORDER BY r.created_at, v.contact_id",
            if before_call { " AND r.created_at < now()" } else { "" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(asked)), Param::array(except)],
    )
    .await?;
    for row in found {
        out.entry(format!("{}:{}", row.string("kind"), row.string("value"))).or_default().push(row.string("contact_id"));
    }
    Ok(out)
}

async fn holders_of_many(db: &Db, place: &Place, values: &[(&str, String)], except: &[String], before_call: bool) -> Result<IndexMap<String, Vec<String>>, Error> {
    let asked: HashSet<(&str, &str)> = values.iter().map(|(kind, value)| (*kind, value.as_str())).collect();
    let (kinds, texts): (IndexSet<&str>, Vec<&str>) = asked.iter().copied().unzip();
    let found = rows(
        db,
        "SELECT kind, value, contact_id FROM contact_values
     WHERE sub_account_id = $1 AND account_id = $2 AND kind = ANY ($3::text[]) AND value = ANY ($4::text[]) AND NOT (contact_id = ANY ($5::uuid[]))",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&kinds.into_iter().collect::<Vec<_>>()), Param::array(&texts), Param::array(except)],
    )
    .await?;
    let mut held: HashMap<String, Vec<String>> = HashMap::new();
    for row in found {
        let (kind, value) = (row.string("kind"), row.string("value"));
        if asked.contains(&(kind.as_str(), value.as_str())) {
            held.entry(row.string("contact_id")).or_default().push(format!("{kind}:{value}"));
        }
    }
    let live = rows(
        db,
        &format!(
            "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'contact' AND id = ANY ($3::uuid[]) AND deleted_at IS NULL{} ORDER BY created_at, id",
            if before_call { " AND created_at < now()" } else { "" }
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&held.keys().collect::<Vec<_>>())],
    )
    .await?;
    let mut out: IndexMap<String, Vec<String>> = IndexMap::new();
    for id in live.iter().map(|row| row.string("id")) {
        for key in held.remove(&id).unwrap_or_default() {
            out.entry(key).or_default().push(id.clone());
        }
    }
    Ok(out)
}

fn word(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Email => "email",
        ValueKind::Phone => "phone number",
    }
}

pub async fn held_message(ctx: &Ctx, db: &Db, place: &Place, kind: ValueKind, value: &str, holder_id: &str) -> Result<String, Error> {
    let found = find_records(db, place, &[holder_id.to_owned()], false).await?;
    if let Some(record) = found.get(holder_id) {
        if can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) {
            let row = load_rows(db, place, &[holder_id.to_owned()], false).await?;
            let name = row.get(holder_id).map_or_else(|| "Another Contact".to_owned(), name_of);
            return Ok(format!("{name} ({holder_id}) already has the {} {value}, and this Sub-account does not allow duplicates.", word(kind)));
        }
    }
    Ok(format!("A Contact with this {} already exists, and this Sub-account does not allow duplicates.", word(kind)))
}

pub struct Valued {
    pub kind: ValueKind,
    pub value: String,
    pub path: String,
}

pub async fn refuse_duplicates(ctx: &Ctx, db: &Db, place: &Place, values: &[Valued], own: &[String], settings: Option<&Settings>) -> Result<(), Error> {
    let loaded;
    let rules = match settings {
        Some(settings) => settings,
        None => {
            loaded = load_settings(db, place, false).await?;
            &loaded
        }
    };
    if rules.duplicates == "allowed" || values.is_empty() {
        return Ok(());
    }
    let pairs: Vec<(ValueKind, String)> = values.iter().map(|v| (v.kind, v.value.clone())).collect();
    lock_values(db, place, &pairs).await?;
    let asked: Vec<(&str, String)> = values.iter().map(|v| (v.kind.as_str(), v.value.clone())).collect();
    let held = holders(db, place, &asked, own, false).await?;
    for v in values {
        if let Some(holder) = held.get(&format!("{}:{}", v.kind.as_str(), v.value)).and_then(|ids| ids.first()) {
            return Err(invalid(&v.path, held_message(ctx, db, place, v.kind, &v.value, holder).await?).into());
        }
    }
    Ok(())
}

pub const AGENT_DELETE_LIMIT: i64 = 100;

pub async fn limit_agent_deletes(ctx: &Ctx, db: &Db, place: &Place) -> Result<(), Error> {
    limit_agent_removals(ctx, db, place, 0).await
}

pub async fn limit_agent_removals(ctx: &Ctx, db: &Db, place: &Place, adding: i64) -> Result<(), Error> {
    let Some(sponsor) = acting_user_of(&ctx.tenant.principal) else { return Ok(()) };
    if !ctx.not_by_a_person() || ctx.approved {
        return Ok(());
    }
    let agents: Vec<&str> = INTERNAL_AGENTS.iter().map(|k| k.as_str()).collect();
    let counted = rows(
        db,
        "SELECT (SELECT count(*) FROM activity_log
     WHERE account_id = $1 AND action = ANY ($4::text[]) AND on_behalf_of = $2 AND principal_kind = ANY ($3::text[])
       AND at > now() - interval '30 days' AND undo_of IS NULL)
     + (SELECT count(*) FROM activity_log e JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
     WHERE e.account_id = $1 AND e.action = 'contacts.merge.many' AND e.on_behalf_of = $2 AND e.principal_kind = ANY ($3::text[])
       AND e.at > now() - interval '30 days' AND e.undo_of IS NULL
       AND l.record_kind = 'contact' AND l.before ->> 'deletedAt' IS NULL AND l.after ->> 'deletedAt' IS NOT NULL) AS n",
        &[text(&place.account_id), text(sponsor), Param::array(&agents), Param::array(&["contacts.delete", "contacts.merge.apply"])],
    )
    .await?;
    let done = counted.first().and_then(|r| r.i64("n")).unwrap_or(0);
    if done >= AGENT_DELETE_LIMIT || (adding > 0 && done + adding > AGENT_DELETE_LIMIT) {
        let message = if done >= AGENT_DELETE_LIMIT {
            format!("Agents acting for this User removed {done} Contacts in the last 30 days, deleting or merging them away, more than {AGENT_DELETE_LIMIT}, so a person must approve each further one.")
        } else {
            format!("Merging {adding} Contacts away would bring the Contacts agents acting for this User removed in the last 30 days to {}, more than {AGENT_DELETE_LIMIT}, so a person must approve it.", done + adding)
        };
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message,
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    Ok(())
}
