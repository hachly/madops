-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE conversation_drafts ADD COLUMN begun_after uuid;
COMMENT ON COLUMN conversation_drafts.begun_after IS 'The newest message there when the draft was first saved: a send that names it is refused once somebody else has written since. Null on drafts saved before this column.';
