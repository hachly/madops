// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::wall_clock;
use madops_base::z::{self, Schema};
use serde_json::json;

pub fn knowledge() -> Schema {
    z::array(crate::schemas::knowledge_item())
}

pub fn knowledge_item() -> Schema {
    z::object([("knowledgeBaseId", z::uuid()), ("sourceId", z::uuid()), ("title", z::string()), ("text", z::string())])
}

pub fn timeline_item() -> Schema {
    z::object([
        ("at", z::bounded_instant()),
        ("kind", z::enumeration(&["turn", "tool", "error", "warning"])),
        ("latencyMs", z::int().gte(0).optional()),
        ("tool", z::string().max(200).optional()),
        ("ms", z::int().gte(0).optional()),
        ("outcome", z::string().max(40).nullable().optional()),
        ("error", z::string().max(500).optional()),
        ("warning", z::string().max(500).optional()),
        ("link", z::url().max(1000).optional()),
    ])
}

pub fn flow() -> Schema {
    z::object([("start", z::string()), ("steps", crate::schemas::steps()), ("off", z::boolean().optional())])
}

pub fn steps() -> Schema {
    z::array(crate::schemas::steps_item()).max(200)
}

pub fn steps_item() -> Schema {
    z::object([
        ("id", z::string().min(1).max(100)),
        ("kind", z::enumeration(&["ask", "say", "branch", "book", "handoff", "end"])),
        ("text", z::string().max(4000).optional()),
        ("saveTo", z::string().max(200).optional()),
        ("next", z::string().nullable().optional()),
        ("branches", z::array(z::object([("when", z::string().max(500)), ("next", z::string())])).max(50).optional()),
    ])
}

pub fn goals_2() -> Schema {
    z::array(crate::schemas::goals_item_2()).max(20)
}

pub fn goals_item_2() -> Schema {
    z::object([
        ("kind", z::enumeration(&["booking", "email", "phone", "field"])),
        ("field", z::string().optional()),
        ("then", z::enumeration(&["end", "continue"]).default(json!("end"))),
        ("workflowId", z::uuid().nullable().optional()),
    ])
}

pub fn http_actions_item() -> Schema {
    z::object([
        ("key", z::string().regex(r#"^[a-z0-9-]+$"#, None).max(60)),
        ("name", z::string().min(1).max(200)),
        ("method", z::enumeration(&["GET", "POST"])),
        ("url", z::string().max(2000)),
        ("params", z::array(z::object([("name", z::string().min(1).max(100)), ("description", z::string().max(500).optional())])).max(20)),
    ])
}

pub fn text_actions_item() -> Schema {
    z::object([("key", z::string().regex(r#"^[a-z0-9-]+$"#, None).max(60)), ("name", z::string().min(1).max(200)), ("message", z::string().trim().min(1).max(1000))])
}

pub fn working_hours() -> Schema {
    z::object([
        ("timeZone", z::string().refine(|v| v.as_str().is_some_and(wall_clock::is_named_time_zone), "Use a named time zone, such as Europe/London.")),
        ("weekly", crate::schemas::weekly()),
        ("exceptions", crate::schemas::exceptions().default(json!([]))),
    ])
}

pub fn weekly() -> Schema {
    z::array(crate::schemas::weekly_item())
}

pub fn weekly_item() -> Schema {
    z::object([("day", z::enumeration(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"])), ("windows", crate::schemas::windows())])
}

pub fn windows() -> Schema {
    z::array(crate::schemas::windows_item()).min(1)
}

pub fn windows_item() -> Schema {
    z::object([("opens", z::string().regex(r#"^([01]\d|2[0-3]):[0-5]\d$"#, None)), ("closes", z::union(vec![z::string().regex(r#"^([01]\d|2[0-3]):[0-5]\d$"#, None), z::literal(json!("24:00"))]))])
}

pub fn exceptions() -> Schema {
    z::array(crate::schemas::exceptions_item())
}

pub fn exceptions_item() -> Schema {
    z::object([("date", z::bounded_local_date()), ("windows", crate::schemas::windows_2())])
}

pub fn windows_2() -> Schema {
    z::array(crate::schemas::windows_item())
}

pub fn live_ai_agents_create_output_shape() -> Schema {
    z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("status", z::enumeration(&["draft", "live", "unpublished"])),
        ("liveVersion", z::int().nullable()),
        ("latestVersion", z::int().nullable()),
        ("draftChanged", z::boolean()),
        ("greeting", z::string().nullable()),
        ("instructions", crate::schemas::instructions_2()),
        ("model", z::string()),
        ("ownKeyId", z::uuid().nullable()),
        ("knowledgeBaseIds", z::array(z::uuid())),
        ("tools", z::array(z::string())),
        ("calendarIds", z::array(z::uuid())),
        ("workflowIds", z::array(z::uuid())),
        ("httpActions", crate::schemas::http_actions_2()),
        ("textActions", crate::schemas::text_actions_2()),
        ("settableFields", z::array(z::string())),
        ("settableTags", z::array(z::string())),
        ("visibleFields", z::array(z::string())),
        ("choices", z::array(z::object([("name", z::string().min(1).max(200)), ("options", z::array(z::string().min(1).max(200)).max(20))]))),
        ("handoff", crate::schemas::handoff_2()),
        ("workingHours", crate::schemas::working_hours().nullable()),
        ("outsideHours", z::enumeration(&["reply", "silent"])),
        ("mode", z::enumeration(&["auto", "suggest"])),
        ("followUps", crate::schemas::follow_ups_2().nullable()),
        ("voice", crate::schemas::voice().nullable()),
        ("knowledgeOnly", z::boolean().optional()),
        ("channelAccountIds", z::array(z::uuid())),
        ("needs", z::array(z::object([("kind", z::enumeration(&["calendar", "workflow", "knowledge-base", "user"])), ("name", z::string()), ("detail", z::string())]))),
        ("sharedItemId", z::uuid().nullable()),
        ("createdAt", z::bounded_instant()),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
}

pub fn instructions_2() -> Schema {
    z::object([("prompt", z::string().max(40000).nullable()), ("flow", crate::schemas::flow().nullable()), ("goals", crate::schemas::goals_2())])
}

pub fn http_actions_2() -> Schema {
    z::array(crate::schemas::http_actions_item())
}

pub fn text_actions_2() -> Schema {
    z::array(crate::schemas::text_actions_item())
}

pub fn handoff_2() -> Schema {
    z::object([("userId", z::uuid().nullable()), ("agentIds", z::array(z::uuid()).max(20)), ("ticket", z::object([("assigneeId", z::uuid().nullable())]).nullable().optional())])
}

pub fn follow_ups_2() -> Schema {
    z::object([
        ("after", z::array(z::object([("amount", z::int().gt(0)), ("unit", z::enumeration(&["minutes", "hours", "days"]))])).min(1).max(10)),
        ("max", z::int().gte(1).lte(1000)),
        ("purpose", z::union(vec![z::literal(json!("marketing")), z::string().regex(r#"^informational:[a-z0-9-]+$"#, None)])),
    ])
}

pub fn voice() -> Schema {
    z::object([
        ("on", z::boolean()),
        ("voiceId", z::string()),
        ("languages", z::array(z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None))),
        ("otherLanguages", z::array(z::string().regex(r#"^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$"#, None)).max(4).optional()),
        ("interruptions", z::enumeration(&["allow", "finish-sentence"])),
        ("silence", z::object([("seconds", z::int().gt(0)), ("prompt", z::string().min(1))]).nullable()),
        ("recording", z::boolean()),
        ("transcripts", z::boolean()),
        ("aiNotice", z::string().nullable()),
        ("recordingNotice", z::string().nullable()),
        ("maxMinutes", z::int().gt(0)),
        ("voicemail", z::string().max(1000).nullable().optional()),
        (
            "engine",
            z::enumeration(&[
                "gemini-3.8-live",
                "gemini-3.8-live-extended-thinking",
                "gemini-3.1-flash-live",
                "gemini-2.5-flash-native-audio",
                "gemini-planner",
                "phonic",
                "pipeline",
                "pipeline-fish",
                "pipeline-gemini-tts",
                "gpt-live",
                "fish-live",
                "pipeline-elevenlabs-v4-turbo",
                "pipeline-elevenlabs-v4",
            ])
            .optional(),
        ),
        ("hearing", z::enumeration(&["gemini-transcribe", "chirp-3", "deepgram-flux"]).optional()),
        ("brain", z::enumeration(&["gemini-3.8-flash", "gemini-4-hydrogen", "gemini-3.5-flash-lite", "gemini-3.6-flash"]).optional()),
        ("elevenVoiceId", z::string().max(64).optional()),
        ("callOpening", z::string().max(500).optional()),
        ("testDirection", z::enumeration(&["inbound", "outbound"]).optional()),
        ("devWorker", z::boolean().optional()),
        ("roomFirst", z::boolean().optional()),
    ])
}

pub fn reply() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            crate::schemas::reply_2(),
            crate::schemas::reply_3(),
            crate::schemas::reply_4(),
            crate::schemas::reply_5(),
            crate::schemas::reply_6(),
            crate::schemas::reply_7(),
            crate::schemas::reply_8(),
        ],
    )
}

pub fn reply_2() -> Schema {
    z::object([("kind", z::literal(json!("text"))), ("text", z::string()), ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))]))])
}

pub fn reply_3() -> Schema {
    z::object([
        ("kind", z::literal(json!("tool-calls"))),
        ("calls", z::array(z::object([("id", z::string()), ("tool", z::string()), ("input", z::unknown()), ("meta", z::record(z::string(), z::unknown()).optional())]))),
        ("text", z::string().optional()),
        ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))])),
    ])
}

pub fn reply_4() -> Schema {
    z::object([
        ("kind", z::literal(json!("image"))),
        ("image", z::object([("name", z::string().optional()), ("contentType", z::string().min(1)), ("contentBase64", z::string())])),
        ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))])),
    ])
}

pub fn reply_5() -> Schema {
    z::object([("kind", z::literal(json!("transcript"))), ("text", z::string()), ("seconds", z::number().gte(0)), ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))]))])
}

pub fn reply_6() -> Schema {
    z::object([
        ("kind", z::literal(json!("speech"))),
        ("audio", z::object([("name", z::string().optional()), ("contentType", z::string().min(1)), ("contentBase64", z::string())])),
        ("seconds", z::number().gte(0)),
        ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))])),
    ])
}

pub fn reply_7() -> Schema {
    z::object([
        ("kind", z::literal(json!("video"))),
        ("video", z::object([("name", z::string().optional()), ("contentType", z::string().min(1)), ("contentBase64", z::string())])),
        ("seconds", z::number().gte(0)),
        ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))])),
    ])
}

pub fn reply_8() -> Schema {
    z::object([("kind", z::literal(json!("embedding"))), ("vectors", z::array(z::array(z::number()))), ("usage", z::object([("input", z::int().gte(0)), ("output", z::int().gte(0))]))])
}

pub fn usage() -> Schema {
    z::object([
        ("provider", z::string()),
        ("model", z::string()),
        ("inputTokens", z::int().gte(0)),
        ("outputTokens", z::int().gte(0)),
        ("cost", z::object([("amountMicros", z::int()), ("currency", z::string().length(3))]).nullable()),
        ("ownKey", z::boolean()),
        ("cached", z::boolean()),
    ])
}
