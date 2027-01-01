-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE sites_webinar_registrants
  ADD COLUMN attended_at timestamptz,
  ADD COLUMN attendance_kept boolean NOT NULL DEFAULT false;
COMMENT ON COLUMN sites_webinar_registrants.attendance_kept IS
  'Whether attended_at says who came. A release before it kept only opened_at, so those who opened the page came once the session starts.';
