// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::kit::kept;
use madops_base::record::{db_of, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{CONVERSATIONS_EDIT, call_data};
use crate::schemas;

const RECORDINGS_SET: &str = r#"jsonb_set(data - 'recordingFailed', '{recording,state}', '"expired"')"#;
const RECORDINGS_HAS: &str = "(data #>> '{recording,state}' IN ('recording', 'stopped') OR (data #>> '{recording,state}' = 'off' AND data ->> 'recordingFailed' = 'true') OR (data ->> 'status' = 'voicemail' AND data ->> 'recordingFileId' IS NOT NULL AND data #>> '{recording,state}' <> 'expired'))";
const TRANSCRIPTS_SET: &str = r#"data || jsonb_build_object('segments', '[]'::jsonb, 'summary', NULL,
            'transcription', jsonb_build_object('state', 'skipped', 'reason', 'Removed after its retention period.'),
            'voicemail', CASE WHEN data -> 'voicemail' = 'null'::jsonb THEN 'null'::jsonb ELSE (data -> 'voicemail') || '{"words": ""}'::jsonb END)"#;
const TRANSCRIPTS_HAS: &str = "((data ? 'nativeTranscript' AND data #>> '{transcription,state}' IN ('pending','stopped')) OR data -> 'segments' <> '[]'::jsonb OR data ->> 'summary' IS NOT NULL OR coalesce(data #>> '{voicemail,words}', '') <> '')";

async fn purge(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("");
    let before = input.get("before").and_then(Value::as_str).unwrap_or("");
    let (set, has) = if kind == "recordings" { (RECORDINGS_SET, RECORDINGS_HAS) } else { (TRANSCRIPTS_SET, TRANSCRIPTS_HAS) };
    let sql = format!(
        "UPDATE phone.objects o SET data = {set}, version = o.version + 1
          WHERE (o.account_id, o.id) IN (
            SELECT account_id, id FROM phone.objects
             WHERE account_id = $2 AND sub_account_id = $1 AND kind = 'call' AND deleted_at IS NULL
               AND coalesce(data ->> 'endedAt', data ->> 'startedAt') IS NOT NULL
               AND coalesce(data ->> 'endedAt', data ->> 'startedAt')::timestamptz < $3::timestamptz AND {has}
             LIMIT 5000 FOR UPDATE SKIP LOCKED)
          RETURNING o.id"
    );
    let rows = db_of(&ctx)?.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before)]).await?;
    if rows.is_empty() {
        return Ok(kept(&ctx, json!({ "removed": 0 })));
    }
    let mut data = serde_json::Map::new();
    data.insert("kind".into(), json!(kind));
    data.insert("before".into(), json!(before));
    data.insert("count".into(), json!(rows.len()));
    ctx.activity.event(BusinessEventInput::new("phone.retention.purged", data));
    Ok(json!({ "removed": rows.len() }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "phone.retention.purge",
        title: "Remove call recordings or transcripts past their retention",
        description: "For the platform's nightly retention run (retention.run) only: removes the recordings, or the transcripts, of this Sub-account's calls that ended before the time given, 5000 a run. The calls stay, with who, when and how they ended. What is removed cannot be restored.",
        input: z::object([("kind", z::enumeration(&["recordings", "transcripts"])), ("before", schemas::instant())]),
        output: z::object([("removed", z::number().int().nonnegative())]),
        scope: ToolScope::SubAccount,
        tables: vec!["phone.objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Removed recordings and transcripts are gone for good."),
        principals: vec![PrincipalKind::System],
        purges: true,
        copy: call_data(),
        permission: CONVERSATIONS_EDIT,
        examples: vec![json!({ "kind": "recordings", "before": "2026-01-01T00:00:00.000Z" })],
        handler: handler(purge),
        ..Tool::default()
    })]
}
