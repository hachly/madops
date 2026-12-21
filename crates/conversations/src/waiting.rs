// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

const POLICY: &str = "(SELECT p.* FROM sla_policies p WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.deleted_at IS NULL)";

pub static REPLY_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "o.direction = 'outbound' AND o.deleted_at IS NULL AND o.status NOT IN ('scheduled', 'cancelled', 'blocked', 'failed')
  AND NOT (o.mailbox_id IS NOT NULL AND o.author_kind IS NULL) AND coalesce(o.author_kind, '') <> 'live-chat'
  AND (coalesce(o.author_kind, '') NOT IN ('workflow', 'system') OR coalesce((SELECT pol.count_automation FROM {POLICY} pol), false))
  AND (coalesce(o.author_kind, '') NOT IN ('live-ai-agent', 'workflow-ai-step') OR coalesce((SELECT pol.count_ai FROM {POLICY} pol), true))"
    )
});

pub static WAITING_SINCE_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(SELECT min(i.at) FROM messages i WHERE i.sub_account_id = c.sub_account_id AND i.account_id = c.account_id AND i.conversation_id = c.id
  AND i.direction = 'inbound' AND i.kind IN ('message', 'voicemail') AND i.deleted_at IS NULL AND NOT (i.mailbox_id IS NOT NULL AND i.author_kind IS NULL)
  AND i.at > coalesce((SELECT max(o.at) FROM messages o WHERE o.sub_account_id = c.sub_account_id AND o.account_id = c.account_id AND o.conversation_id = c.id AND {}), '-infinity'::timestamptz))",
        *REPLY_SQL
    )
});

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
