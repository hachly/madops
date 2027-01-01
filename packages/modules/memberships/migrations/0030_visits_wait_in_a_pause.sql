-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE membership_visits
  DROP CONSTRAINT membership_visits_kind_check,
  DROP CONSTRAINT membership_visits_check2,
  ADD CONSTRAINT membership_visits_kind_check CHECK (kind IN ('grant', 'used', 'back', 'adjusted', 'ended', 'moved')),
  ADD CONSTRAINT membership_visits_later_check CHECK (kind = 'grant' OR (visits IS NOT NULL AND valid_from IS NULL AND (valid_until IS NOT NULL) = (kind = 'moved') AND calendar_ids IS NULL AND entitlement_id IS NULL)),
  ADD CONSTRAINT membership_visits_moved_check CHECK (kind <> 'moved' OR visits = 0);
