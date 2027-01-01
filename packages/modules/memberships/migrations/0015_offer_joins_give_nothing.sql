-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE membership_group_members
  DROP CONSTRAINT membership_group_members_status_check,
  ADD CONSTRAINT membership_group_members_status_check CHECK (status IN ('requested', 'active', 'offer', 'left', 'banned', 'declined'));

UPDATE membership_group_members g
   SET status = 'offer', version = g.version + 1, updated_at = now()
 WHERE g.status = 'active'
   AND (
     (g.terms_accepted_at IS NOT NULL AND g.joined_at = g.terms_accepted_at)
     OR (
       coalesce((SELECT c.data ->> 'joinPolicy' FROM membership_objects c
                  WHERE c.sub_account_id = g.sub_account_id AND c.account_id = g.account_id AND c.id = g.community_id), 'invite') <> 'open'
       AND coalesce((SELECT a.principal_kind = 'member' AND a.action = 'memberships.communities.join'
                       FROM activity_log_lines l
                       JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
                      WHERE l.account_id = g.account_id AND l.sub_account_id = g.sub_account_id
                        AND l.record_kind = 'membership-group-member'
                        AND l.record_id = md5(g.community_id::text || ':' || g.contact_id::text)::uuid
                        AND l.after ->> 'status' = 'active' AND (l.before IS NULL OR l.before ->> 'status' IS DISTINCT FROM 'active')
                      ORDER BY a.at DESC, l.line DESC
                      LIMIT 1), false)
       AND EXISTS (SELECT 1 FROM membership_entitlements e
                     LEFT JOIN membership_objects o ON o.sub_account_id = e.sub_account_id AND o.account_id = e.account_id AND o.id = e.offer_id
                    WHERE e.sub_account_id = g.sub_account_id AND e.account_id = g.account_id AND e.contact_id = g.contact_id
                      AND ((e.item_kind = 'community' AND e.item_id = g.community_id)
                        OR coalesce(o.data -> 'items', '[]'::jsonb) @> jsonb_build_array(jsonb_build_object('kind', 'community', 'id', g.community_id::text))))
     )
   );
