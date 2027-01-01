-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE conversations ADD COLUMN suggested_after uuid;
COMMENT ON COLUMN conversations.suggested_after IS 'The message the suggested reply answers: a send that names it is refused once somebody else has written since. Null on replies suggested before this column.';
