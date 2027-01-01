-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE membership_members ADD COLUMN lessons_told_at timestamptz NOT NULL DEFAULT now();

DELETE FROM engine.scheduled_event WHERE tool = 'memberships.lessons.tell';

INSERT INTO membership_group_members AS g (sub_account_id, account_id, community_id, contact_id, status, joined_at, welcomed_at)
SELECT e.sub_account_id, e.account_id, c.id, e.contact_id, 'offer', min(e.starts_at), now()
  FROM membership_entitlements e
  LEFT JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id
  JOIN membership_objects c ON c.sub_account_id = e.sub_account_id AND c.account_id = e.account_id AND c.kind = 'community'
   AND (c.id = e.item_id OR o.data -> 'items' @> jsonb_build_array(jsonb_build_object('kind', 'community', 'id', c.id::text)))
 WHERE e.ended_at IS NULL AND e.starts_at <= now() AND (e.ends_at IS NULL OR e.ends_at > now())
   AND (o.deleted_at IS NULL OR e.ends_at = (e.surfaces ->> 'paidUntil')::timestamptz)
 GROUP BY e.sub_account_id, e.account_id, c.id, e.contact_id
ON CONFLICT (sub_account_id, account_id, community_id, contact_id) DO UPDATE
   SET status = 'offer', joined_at = excluded.joined_at, welcomed_at = coalesce(g.welcomed_at, excluded.welcomed_at), updated_at = now(), version = g.version + 1
 WHERE g.status IN ('requested', 'declined');
