-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE sites_projects SET purge_at = deleted_at + tenancy.trash_time() WHERE deleted_at IS NOT NULL AND purged_at IS NULL AND purge_at < deleted_at + tenancy.trash_time();
