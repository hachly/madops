-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE message_dispatches ADD COLUMN started_with text CHECK (started_with IS NULL OR btrim(started_with) <> '');
