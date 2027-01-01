-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE record_files
  ADD COLUMN owner_kind text,
  ADD COLUMN owner_id uuid,
  ADD CONSTRAINT record_files_owner CHECK ((owner_kind IS NULL) = (owner_id IS NULL));
