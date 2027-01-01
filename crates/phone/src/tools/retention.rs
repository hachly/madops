// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::erasing::{CALL_RECORDINGS, PORTION_ROWS, Pass, erase_in_portions};
use madops_base::json::iso_ms;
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
    if input.get("handOver").and_then(Value::as_bool) == Some(true) {
        let days = hand_over(&ctx).await?;
        return Ok(kept(&ctx, days.map_or(json!({ "removed": 0 }), |days| json!({ "removed": 0, "keepDays": days }))));
    }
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

pub const AUDIO_WORKER: &str = "phone.expired-recordings";

const PHONE_CHOSEN: &str = "p.data ->> 'recordingRetentionDays' IS NOT NULL AND (p.data ->> 'recordingRetentionDays' <> '365' OR EXISTS (
                        SELECT 1 FROM activity_log_lines l WHERE l.account_id = p.account_id AND l.sub_account_id = p.sub_account_id AND l.record_kind = 'phone-settings'
                           AND l.record_id = p.id AND l.before #>> '{data,recordingRetentionDays}' <> '365'))";

async fn hand_over(ctx: &Ctx) -> Result<Option<i64>, Error> {
    let place = place_of(&ctx.tenant)?;
    let sql = format!(
        "UPDATE phone.objects o SET data = o.data - 'recordingRetentionDays', version = o.version + 1 FROM (
            SELECT p.account_id, p.id, CASE WHEN {PHONE_CHOSEN} THEN least((p.data ->> 'recordingRetentionDays')::numeric, 36500)::bigint END AS days FROM phone.objects p
             WHERE p.account_id = $2 AND p.sub_account_id = $1 AND p.kind = 'settings' AND p.key = 'settings' AND p.data ->> 'recordingRetentionDays' IS NOT NULL FOR UPDATE) had
          WHERE o.account_id = had.account_id AND o.id = had.id RETURNING had.days"
    );
    let rows = db_of(ctx)?.query(&sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]).await?;
    Ok(rows.first().and_then(|row| row.i64("days")))
}

async fn erase_audio_of_erased(platform: &Platform) -> Result<(), Error> {
    let sql = r#"WITH gone AS (
            UPDATE owned_files f SET deleted_at = now(), version = f.version + 1 FROM public.phone_erased_calls() c
             WHERE f.sub_account_id = c.sub_account_id AND f.account_id = c.account_id AND f.owner_id = c.id AND f.owner_kind = 'phone-call-recording' AND f.deleted_at IS NULL
            RETURNING f.sub_account_id, f.account_id, f.owner_id, f.storage_key),
          marked AS (
            UPDATE phone.objects o SET data = jsonb_set(o.data - 'recordingFailed', '{recording,state}', '"expired"'), version = o.version + 1
             WHERE (o.account_id, o.id) IN (SELECT account_id, owner_id FROM gone) AND o.data #>> '{recording,state}' NOT IN ('expired', 'not-consented'))
          UPDATE record_file_blobs b SET content = '\x'::bytea FROM gone
           WHERE b.sub_account_id = gone.sub_account_id AND b.account_id = gone.account_id AND b.storage_key = gone.storage_key"#;
    platform.database.system(|db| async move { Ok(db.execute(sql, &[]).await?) }).await.map(|_| ())
}

pub async fn erase_audio(platform: Platform, pass: Pass) -> Result<(), Error> {
    let erased = erase_audio_of_erased(&platform).await;
    let due = format!("SELECT f.sub_account_id, f.account_id, f.id, f.size AS bytes,
                 greatest(0, ceil(extract(epoch FROM (
                   SELECT max(s.updated_at) FROM platform_objects s
                    WHERE s.account_id = f.account_id AND (s.sub_account_id = f.sub_account_id OR s.sub_account_id IS NULL) AND s.kind = 'setting' AND s.data ->> 'key' = 'retention.recordings')
                   + interval '1 day' - $1::timestamptz) / 3600))::int AS hours,
                 concat(CASE WHEN keep.of_account AND p.id IS NULL THEN 'its Account chose ' ELSE 'this Sub-account chose ' END,
                   greatest(nullif(keep.days, 'kept')::int, CASE WHEN p.id IS NOT NULL THEN least((p.data ->> 'recordingRetentionDays')::numeric, 36500)::int END), ' days') AS because
                 FROM owned_files f
                 JOIN LATERAL (
                   SELECT o.data #>> '{{recording,state}}' AS state, coalesce(o.data ->> 'endedAt', o.data ->> 'startedAt')::timestamptz AS at FROM phone.objects o
                    WHERE f.owner_kind = 'phone-call-recording' AND o.account_id = f.account_id AND o.sub_account_id = f.sub_account_id AND o.id = f.owner_id AND o.kind = 'call'
                   UNION ALL SELECT h.call ->> 'recordingState', h.at FROM conversation_history h
                    WHERE f.owner_kind = 'imported-call' AND h.account_id = f.account_id AND h.sub_account_id = f.sub_account_id AND h.id = f.owner_id) o ON o.state = 'expired'
                 LEFT JOIN LATERAL (
                   SELECT s.data ->> 'value' AS days, s.sub_account_id IS NULL AS of_account FROM platform_objects s
                    WHERE s.account_id = f.account_id AND (s.sub_account_id = f.sub_account_id OR s.sub_account_id IS NULL)
                      AND s.kind = 'setting' AND s.data ->> 'key' = 'retention.recordings' AND s.deleted_at IS NULL
                    ORDER BY (s.sub_account_id IS NULL AND s.data ->> 'locked' = 'true') DESC, s.sub_account_id NULLS LAST LIMIT 1) keep ON true
                 LEFT JOIN phone.objects p ON p.account_id = f.account_id AND p.sub_account_id = f.sub_account_id AND p.kind = 'settings' AND p.key = 'settings' AND p.deleted_at IS NULL
                      AND {PHONE_CHOSEN}
                WHERE f.owner_kind IN ('phone-call-recording', 'imported-call') AND f.deleted_at IS NULL
                  AND NOT EXISTS (SELECT 1 FROM consent_entries e WHERE e.account_id = f.account_id AND lower(e.evidence ->> 'recordingFileId') = f.id::text)
                  AND (keep.days IS NOT NULL OR p.id IS NOT NULL)
                  AND (keep.days IS NULL OR o.at < $1::timestamptz - make_interval(days => nullif(keep.days, 'kept')::int))
                  AND (p.id IS NULL OR o.at < $1::timestamptz - make_interval(days => least((p.data ->> 'recordingRetentionDays')::numeric, 36500)::int))
                ORDER BY f.created_at");
    let erase = format!(
        r"WITH {PORTION_ROWS}, gone AS (
            UPDATE owned_files f SET deleted_at = now(), version = f.version + 1 FROM due
             WHERE f.sub_account_id = due.sub_account_id AND f.account_id = due.account_id AND f.id = due.id AND f.deleted_at IS NULL
            RETURNING f.sub_account_id, f.account_id, f.storage_key)
          UPDATE record_file_blobs b SET content = '\x'::bytea FROM gone
           WHERE b.sub_account_id = gone.sub_account_id AND b.account_id = gone.account_id AND b.storage_key = gone.storage_key"
    );
    erase_in_portions(&platform.database, pass, CALL_RECORDINGS, &due, &[Param::from(iso_ms(platform.now()))], &erase).await.and(erased)
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "phone.retention.purge",
        title: "Remove call recordings or transcripts past their retention",
        description: "For the platform's nightly retention run (retention.run) only: removes the recordings, or the transcripts, of this Sub-account's calls that ended before the time given, 5000 a run. The calls stay, with who, when and how they ended. What is removed cannot be restored.",
        input: z::object([
            ("kind", z::enumeration(&["recordings", "transcripts"])),
            ("before", schemas::instant()),
            ("handOver", z::boolean().optional().describe("Removes nothing: gives up the keeping time an older release kept in the phone settings, and answers it as keepDays when somebody chose it.")),
        ]),
        output: z::object([("removed", z::number().int().nonnegative()), ("keepDays", z::number().int().positive().optional())]),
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
