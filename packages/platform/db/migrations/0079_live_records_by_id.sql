-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE INDEX records_live_by_id ON records (sub_account_id, account_id, id) INCLUDE (kind, created_at) WHERE deleted_at IS NULL;
