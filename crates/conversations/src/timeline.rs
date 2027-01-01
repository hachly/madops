// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::record::access::may_do;
use madops_base::record::hooks::{LinkTarget, TimelineEntry, TimelineSubject};
use madops_base::record::names_shown;
use madops_base::record::{Place, db_of};
use madops_base::tool::RoleAction;
use serde_json::{Value, json};

use crate::export_pdf::call_words;
use crate::store::{MODULE, conversation_sight_sql, message_sight_sql, seen_contacts, sees_contact, visible_sql};
use crate::util::{arr, get, id_of, iso_at, placeholder, rows_of, s, text};

const TIMELINE_LIMIT: i64 = 500;

pub async fn conversation_timeline(
    ctx: &Ctx,
    place: &Place,
    subject: &TimelineSubject,
) -> Result<Vec<TimelineEntry>, Error> {
    let mut kinds: Vec<&str> = Vec::new();
    if subject.types.iter().any(|t| t == "message") {
        kinds.extend(["message", "comment", "feedback"]);
    }
    if subject.types.iter().any(|t| t == "call") {
        kinds.extend(["call", "voicemail"]);
    }
    if kinds.is_empty() || !may_do(ctx, place, MODULE, RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let mut params: Vec<Param> = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        arr(&kinds),
    ];
    let mut sources: Vec<String> = Vec::new();
    if subject.record.kind == "contact" {
        sources.push(format!(
            "m.contact_id = {}::uuid",
            placeholder(&mut params, Param::from(subject.record.id.as_str()))
        ));
    }
    let whole: Vec<String> = subject
        .conversations
        .iter()
        .filter(|c| c.message_ids.is_none())
        .map(|c| c.conversation_id.clone())
        .collect();
    if !whole.is_empty() {
        sources.push(format!(
            "m.conversation_id = ANY ({}::uuid[])",
            placeholder(&mut params, arr(&whole))
        ));
    }
    let some: Vec<Value> = subject
        .conversations
        .iter()
        .filter_map(|c| {
            c.message_ids
                .as_ref()
                .map(|ms| json!({ "c": c.conversation_id, "ms": ms }))
        })
        .collect();
    if !some.is_empty() {
        sources.push(format!(
            "EXISTS (SELECT 1 FROM jsonb_to_recordset({}::jsonb) AS x(c uuid, ms uuid[]) WHERE m.conversation_id = x.c AND m.id = ANY (x.ms))",
            placeholder(&mut params, Param::from(stringify(&Value::Array(some))))
        ));
    }
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let contact_seen = visible_sql("m.contact_id", &ctx.visibility, &mut params);
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let sql = format!(
        "SELECT m.id, m.kind, m.direction, m.subject, m.body, m.call, m.at FROM messages m
     JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id
     WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.kind = ANY ($3::text[]) AND m.deleted_at IS NULL AND c.deleted_at IS NULL
       AND ({}) AND {contact_seen} AND {sight}
     ORDER BY m.at DESC, m.id DESC LIMIT {TIMELINE_LIMIT}",
        sources.join(" OR ")
    );
    let db = db_of(ctx)?;
    let mut found = rows_of(db, &sql, &params).await?;
    if subject.record.kind == "contact" && sees_contact(ctx, db, place, &subject.record.id).await? {
        let imported = format!(
            "SELECT id, kind, direction, subject, body, call, at FROM conversation_history
              WHERE sub_account_id = $1 AND account_id = $2 AND kind = ANY ($3::text[]) AND contact_id = $4 ORDER BY at DESC, id DESC LIMIT {TIMELINE_LIMIT}"
        );
        params.truncate(3);
        params.push(Param::from(subject.record.id.as_str()));
        found.extend(rows_of(db, &imported, &params).await?);
    }
    Ok(found
        .iter()
        .map(|m| {
            let kind = s(m, "kind");
            let call = kind == "call" || kind == "voicemail";
            let summary = if call {
                call_words(get(m, "call"))
            } else {
                let subject = text(m, "subject").unwrap_or_default();
                let subject = madops_base::shared::js::trim(&subject);
                if subject.is_empty() { madops_base::shared::js::trim(&s(m, "body")).to_owned() } else { subject.to_owned() }
            };
            TimelineEntry {
                id: format!("message:{}", id_of(m)),
                type_: if call { "call" } else { "message" }.to_owned(),
                at: iso_at(m, "at").unwrap_or_default(),
                ref_id: Some(id_of(m)),
                field: None,
                summary: madops_base::shared::js::slice(&summary, 0, Some(140)),
            }
        })
        .collect())
}

pub async fn contact_names(ctx: &Ctx, place: &Place, ids: &[String]) -> Result<BTreeMap<String, String>, Error> {
    let db = db_of(ctx)?;
    let found = rows_of(
        db,
        "SELECT id, contact_id FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), arr(ids)],
    )
    .await?;
    let contacts: Vec<String> = found.iter().map(|c| s(c, "contact_id")).collect();
    let names = names_shown(ctx, place, &contacts).await?;
    Ok(found.iter().filter_map(|c| Some((id_of(c), names.get(&s(c, "contact_id"))?.clone()))).collect())
}

pub async fn linkable_conversations(
    ctx: &Ctx,
    place: &Place,
    targets: &[LinkTarget],
) -> Result<Vec<(String, HashSet<String>)>, Error> {
    let mut out: Vec<(String, HashSet<String>)> = Vec::new();
    if targets.is_empty() {
        return Ok(out);
    }
    let db = db_of(ctx)?;
    let ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
    let mut params: Vec<Param> = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
        arr(&ids),
    ];
    let sight = conversation_sight_sql(ctx, place, &mut params).await?;
    let live = rows_of(
        db,
        &format!("SELECT c.id, c.contact_id FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = ANY ($3::uuid[]) AND c.deleted_at IS NULL AND {sight}"),
        &params,
    )
    .await?;
    let contacts: Vec<String> = live.iter().map(|c| s(c, "contact_id")).collect();
    let seen = seen_contacts(ctx, db, place, &contacts).await?;
    for c in live.iter().filter(|c| seen.contains(&s(c, "contact_id"))) {
        let id = id_of(c);
        if !out.iter().any(|(k, _)| *k == id) {
            out.push((id, HashSet::new()));
        }
    }
    let asked: Vec<Value> = targets
        .iter()
        .filter(|t| out.iter().any(|(k, _)| *k == t.id))
        .flat_map(|t| t.parts.iter().map(|m| json!({ "c": t.id, "m": m })))
        .collect();
    if !asked.is_empty() {
        let mut part_params: Vec<Param> = vec![
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(stringify(&Value::Array(asked))),
        ];
        let message_sight = message_sight_sql(ctx, place, &mut part_params).await?;
        let parts = rows_of(
            db,
            &format!(
                "SELECT m.conversation_id, m.id FROM messages m JOIN jsonb_to_recordset($3::jsonb) AS x(c uuid, m uuid) ON m.conversation_id = x.c AND m.id = x.m
       WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.deleted_at IS NULL AND {message_sight}"
            ),
            &part_params,
        )
        .await?;
        for part in &parts {
            let conversation = s(part, "conversation_id");
            if let Some((_, set)) = out.iter_mut().find(|(k, _)| *k == conversation) {
                set.insert(id_of(part));
            }
        }
    }
    Ok(out)
}
