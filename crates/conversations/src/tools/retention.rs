// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::kept;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::error::Error;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::seams::search::SourceIndex;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::deps_of;
use crate::schemas::instant;
use crate::store::MODULE;
use crate::util::{id_of, p, pv, rows_of};

const BATCH: i64 = 5_000;

const KINDS: [&str; 4] = [
    "message-bodies",
    "message-events",
    "recordings",
    "transcripts",
];

fn remove(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "message-bodies" => (
            "body = '', html = NULL, send_body = NULL, send_html = NULL",
            "(body <> '' OR html IS NOT NULL OR send_body IS NOT NULL OR send_html IS NOT NULL)",
        ),
        "message-events" => (
            "status_history = '[]'::jsonb",
            "status_history <> '[]'::jsonb",
        ),
        "transcripts" => (
            "call = call || '{\"transcript\": null}'::jsonb, body = CASE WHEN kind IN ('call', 'voicemail') THEN '' ELSE body END",
            "call ->> 'transcript' IS NOT NULL",
        ),
        _ => (
            "call = (call - 'recordingUnavailable') || '{\"recording\": false, \"recordingState\": \"expired\"}'::jsonb",
            "((call ->> 'recording')::boolean IS TRUE OR call ->> 'recordingState' = 'failed' OR call ->> 'recordingUnavailable' = 'true')",
        ),
    }
}

fn remove_imported(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "message-bodies" => Some(("body = '', html = NULL", "(body <> '' OR html IS NOT NULL)")),
        "recordings" => Some(("call = call || '{\"recording\": false, \"recordingState\": \"expired\"}'::jsonb", "(call ->> 'recording')::boolean")),
        _ => None,
    }
}

async fn purge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let kind = input["kind"].as_str().unwrap_or_default().to_owned();
    let (set, has) = remove(&kind);
    let db = db_of(&ctx)?;
    let mut found = rows_of(
        db,
        &format!(
            "UPDATE messages m SET {set}, version = m.version + 1
          WHERE (m.sub_account_id, m.account_id, m.id) IN (
            SELECT sub_account_id, account_id, id FROM messages
             WHERE sub_account_id = $1 AND account_id = $2 AND at < $3::timestamptz AND {has}
             LIMIT {BATCH} FOR UPDATE SKIP LOCKED)
          RETURNING m.id"
        ),
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            pv(&input["before"]),
        ],
    )
    .await?;
    if let Some((set, has)) = remove_imported(&kind) {
        let sql = format!(
            "UPDATE conversation_history h SET {set} WHERE (h.sub_account_id, h.account_id, h.id) IN (
               SELECT sub_account_id, account_id, id FROM conversation_history
                WHERE sub_account_id = $1 AND account_id = $2 AND at < $3::timestamptz AND {has} LIMIT {BATCH} FOR UPDATE SKIP LOCKED)
             RETURNING h.id"
        );
        found.extend(rows_of(db, &sql, &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), pv(&input["before"])]).await?);
    }
    if found.is_empty() {
        return Ok(kept(&ctx, json!({ "removed": 0 })));
    }
    if kind == "message-bodies" || kind == "transcripts" {
        if let Some(index) = deps_of(&ctx)?.search() {
            let ids: Vec<String> = found.iter().map(id_of).collect();
            index.delete_documents(SourceIndex::Messages, &ids).await?;
        }
    }
    let data = json!({ "kind": kind, "before": input["before"], "count": found.len() });
    ctx.activity.event(BusinessEventInput::new(
        "conversations.retention.purged",
        data.as_object().cloned().unwrap_or_default(),
    ));
    Ok(json!({ "removed": found.len() }))
}

pub fn tools() -> Vec<Tool> {
    let purge = record_tool(Tool {
        name: "conversations.retention.purge",
        title: "Remove message data past its retention",
        description: "For the platform's nightly retention run (retention.run) only: removes from this Sub-account's messages older than the time given one kind of data (their bodies, their delivery events, or the transcripts and recordings of calls and voicemails), 5000 a run, keeping who, when, the Channel and the status. Removed bodies and transcripts leave the search index at once. What is removed cannot be restored.",
        input: z::object([("kind", z::enumeration(&KINDS)), ("before", instant())]),
        output: z::object([("removed", z::number().int().nonnegative())]),
        tables: vec!["messages", "conversation_history"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Removed message data is gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission {
            module: MODULE,
            action: RoleAction::Delete,
        },
        examples: vec![json!({ "kind": "message-bodies", "before": "2026-01-01T00:00:00.000Z" })],
        handler: handler(purge),
        ..Tool::default()
    });
    vec![purge]
}
