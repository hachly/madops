-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflow_enrollments ADD COLUMN about text;
CREATE UNIQUE INDEX workflow_enrollments_one_active_about ON workflow_enrollments (sub_account_id, account_id, workflow_id, record_id, coalesce(about, '')) WHERE status = 'active' AND NOT test AND deleted_at IS NULL;
DROP INDEX workflow_enrollments_one_active;
