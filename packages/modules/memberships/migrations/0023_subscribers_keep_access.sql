-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

WITH named AS (
  SELECT o.sub_account_id, o.account_id, o.id,
         CASE WHEN pg_input_is_valid(o.data ->> 'closesAt', 'timestamptz') THEN (o.data ->> 'closesAt')::timestamptz END AS closes_at,
         coalesce((SELECT s.time_zone FROM client_settings s WHERE s.sub_account_id = o.sub_account_id AND s.account_id = o.account_id), 'UTC') AS zone
    FROM membership_objects o
   WHERE o.kind = 'offer' AND o.deleted_at IS NULL AND o.data ->> 'closesAt' IS NOT NULL
), starts AS (
  SELECT n.*, ((n.closes_at AT TIME ZONE n.zone)::date + 1)::timestamp AT TIME ZONE n.zone - interval '1 millisecond' AS day_ends
    FROM named n
    CROSS JOIN LATERAL (
      SELECT a.principal_kind
        FROM activity_log_lines l JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
       WHERE l.account_id = n.account_id AND l.sub_account_id = n.sub_account_id AND l.record_kind = 'membership-offer' AND l.record_id = n.id
         AND l.after #>> '{data,closesAt}' IS DISTINCT FROM l.before #>> '{data,closesAt}'
       ORDER BY l.version_after DESC LIMIT 1
    ) told
   WHERE n.closes_at > now() AND (n.closes_at AT TIME ZONE n.zone)::time = '00:00' AND told.principal_kind = 'user'
)
UPDATE membership_objects o
   SET data = o.data || jsonb_build_object('closesAt', to_char(s.day_ends AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')), version = o.version + 1
  FROM starts s
 WHERE o.sub_account_id = s.sub_account_id AND o.account_id = s.account_id AND o.id = s.id;

WITH sold AS MATERIALIZED (
  SELECT o.sub_account_id, o.account_id, o.id,
         ARRAY(SELECT c.id FROM membership_objects c
                WHERE c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.kind = 'community'
                  AND o.data -> 'items' @> jsonb_build_array(jsonb_build_object('kind', 'community', 'id', c.id::text))) AS communities
    FROM membership_objects o
   WHERE o.kind = 'offer' AND o.deleted_at IS NULL
), kept AS (
  UPDATE membership_entitlements e
     SET ends_at = NULL, version = e.version + 1
    FROM sold o
   WHERE e.sub_account_id = o.sub_account_id AND e.account_id = o.account_id AND e.offer_id = o.id AND e.ends_at IS NOT NULL
     AND e.ended_at IS NULL AND e.source = 'purchase' AND e.surfaces ->> 'subscriptionId' IS NOT NULL AND NOT e.surfaces ? 'paidUntil'
  RETURNING e.sub_account_id, e.account_id, e.contact_id, e.starts_at, o.communities
)
INSERT INTO membership_group_members AS g (sub_account_id, account_id, community_id, contact_id, status, joined_at, welcomed_at)
SELECT k.sub_account_id, k.account_id, c.id, k.contact_id, 'offer', min(k.starts_at), now()
  FROM kept k CROSS JOIN unnest(k.communities) AS c(id)
 WHERE k.starts_at <= now()
 GROUP BY k.sub_account_id, k.account_id, c.id, k.contact_id
ON CONFLICT (sub_account_id, account_id, community_id, contact_id) DO UPDATE
   SET status = 'offer', joined_at = excluded.joined_at, welcomed_at = coalesce(g.welcomed_at, excluded.welcomed_at), updated_at = now(), version = g.version + 1
 WHERE g.status IN ('requested', 'declined');
