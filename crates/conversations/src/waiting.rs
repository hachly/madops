// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use crate::store::ticket_shares;

const POLICY: &str = "(SELECT p.* FROM sla_policies p WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.deleted_at IS NULL)";

pub fn beside_tickets(m: &str) -> String {
    format!("({m}.mailbox_id IS NOT NULL AND {m}.author_kind IS NULL AND NOT {}))", ticket_shares(m))
}

pub fn talked(m: &str) -> String {
    format!("({m}.call IS NULL OR {m}.call ->> 'result' = 'answered')")
}

pub fn by_itself(m: &str) -> String {
    format!("({m}.bulk_job_id IS NOT NULL OR coalesce({m}.purpose, 'informational:conversation') NOT IN ('informational:conversation', 'informational:utility'))")
}

pub fn lost(status: &str) -> bool {
    LOST.contains(&status)
}

const LOST: [&str; 3] = ["blocked", "failed", "undelivered"];

pub fn lost_sql(m: &str) -> String {
    format!("{m}.status IN ('{}')", LOST.join("', '"))
}

pub fn went(m: &str) -> String {
    format!("{m}.status NOT IN ('scheduled', 'cancelled') AND NOT {}", lost_sql(m))
}

fn counts(m: &str) -> String {
    format!("{} AND {}", answers(m), went(m))
}

pub fn answers(m: &str) -> String {
    format!(
        "{} AND {m}.deleted_at IS NULL
  AND NOT {} AND coalesce({m}.author_kind, '') <> 'live-chat'
  AND ((coalesce({m}.author_kind, '') NOT IN ('workflow', 'system') AND (coalesce({m}.author_kind, '') IN ('live-ai-agent', 'workflow-ai-step') OR NOT {} OR ({m}.template_id IS NOT NULL AND {m}.bulk_job_id IS NULL))) OR coalesce((SELECT pol.count_automation FROM {POLICY} pol), false))
  AND ((coalesce({m}.author_kind, '') NOT IN ('live-ai-agent', 'workflow-ai-step') AND {m}.call ->> 'byAiAgent' IS DISTINCT FROM 'true') OR coalesce((SELECT pol.count_ai FROM {POLICY} pol), true))",
        talked(m),
        beside_tickets(m),
        by_itself(m)
    )
}

pub static REPLY_SQL: LazyLock<String> = LazyLock::new(|| format!("(((o.direction = 'outbound' OR o.kind = 'call') AND {}) OR EXISTS (SELECT 1 {ELSEWHERE} AND {}))", counts("o"), counts("a")));

const ELSEWHERE: &str = "FROM messages a WHERE o.direction = 'internal' AND a.sub_account_id = o.sub_account_id AND a.account_id = o.account_id AND a.id = CASE o.in_reply_to ->> 'kind' WHEN 'answer' THEN (o.in_reply_to ->> 'externalId')::uuid END";

const WROTE_SQL: &str = "o.direction = 'inbound' AND o.kind IN ('message', 'voicemail') AND o.deleted_at IS NULL";
const MISSED_SQL: &str = "o.direction = 'inbound' AND o.kind = 'call' AND o.deleted_at IS NULL AND o.call ->> 'result' NOT IN ('answered', 'ringing', 'queued', 'forwarded')";

pub static ASK_SQL: LazyLock<String> = LazyLock::new(|| format!("(({WROTE_SQL} AND NOT {}) OR ({MISSED_SQL}))", beside_tickets("o")));

pub static UNANSWERED_SINCE_SQL: LazyLock<String> = LazyLock::new(|| {
    let from = "FROM messages o WHERE o.sub_account_id = c.sub_account_id AND o.account_id = c.account_id AND o.conversation_id = c.id";
    let (beside, counts, elsewhere, went) = (beside_tickets("o"), counts("o"), counts("a"), went("o"));
    format!(
        "(SELECT least(
    (SELECT min(o.at) {from} AND {WROTE_SQL} AND NOT {beside} AND o.at > r.at),
    (SELECT min(o.at) {from} AND {MISSED_SQL} AND o.at > r.at),
    CASE WHEN r.at = '-infinity' AND EXISTS (SELECT 1 FROM records k WHERE k.sub_account_id = c.sub_account_id AND k.account_id = c.account_id AND k.id = c.contact_id AND k.created_at > c.created_at - interval '1 day')
      THEN (SELECT min(o.at) {from} AND o.direction = 'outbound' AND o.author_kind = 'workflow' AND o.deleted_at IS NULL AND {went}) END)
  FROM (SELECT coalesce(greatest((SELECT max(o.at) {from} AND o.direction = 'outbound' AND {counts}), (SELECT max((SELECT a.at {ELSEWHERE} AND {elsewhere})) {from} AND o.direction = 'internal'), (SELECT max(o.at) {from} AND o.direction = 'inbound' AND o.kind = 'call' AND {counts})), '-infinity'::timestamptz) AS at OFFSET 0) r)"
    )
});

pub static WAITING_SINCE_SQL: LazyLock<String> = LazyLock::new(|| format!("(CASE WHEN c.status <> 'closed' THEN {} END)", *UNANSWERED_SINCE_SQL));

pub fn sla_channel(column: &str) -> String {
    format!("(CASE WHEN {column} IN ('call', 'mms') THEN 'sms' ELSE {column} END)")
}

pub static OVERDUE_MINUTES_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(SELECT coalesce((pol.conversation_channel_minutes ->> {})::int, pol.conversation_response_minutes) FROM {POLICY} pol)",
        sla_channel("c.channel")
    )
});

pub static DUE_SOON_MINUTES_SQL: LazyLock<String> =
    LazyLock::new(|| format!("(SELECT pol.conversation_due_soon_minutes FROM {POLICY} pol)"));
