-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE contacts c SET first_name = NULL, handles = (
  SELECT jsonb_agg(CASE
    WHEN h ->> 'channel' = 'live-chat' OR (h ->> 'channel' IN ('facebook', 'instagram') AND c.first_name NOT LIKE '@%') THEN h
    ELSE h || jsonb_build_object('username', c.first_name) END)
  FROM jsonb_array_elements(c.handles) h)
WHERE jsonb_array_length(c.handles) > 0 AND c.last_name IS NULL AND c.erased_at IS NULL
  AND ((c.first_name ~ '^@[A-Za-z0-9._]{1,30}$' AND EXISTS (SELECT 1 FROM jsonb_array_elements(c.handles) h WHERE h ->> 'channel' <> 'live-chat'))
    OR EXISTS (SELECT 1 FROM jsonb_array_elements(c.handles) h WHERE h ->> 'value' = c.first_name));
