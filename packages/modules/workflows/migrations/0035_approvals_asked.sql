-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflow_approval_requests ADD COLUMN decided_at timestamptz, ADD COLUMN shown text, ADD COLUMN told_ids uuid[] NOT NULL DEFAULT '{}';
UPDATE workflow_approval_requests r
   SET decided_at = coalesce((SELECT max(a.at) FROM activity_log_lines l JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
                      WHERE l.account_id = r.account_id AND l.sub_account_id = r.sub_account_id AND l.record_kind = 'workflow-approval-request' AND l.record_id = r.id), r.created_at)
 WHERE r.status IN ('approved', 'rejected');
UPDATE workflow_enrollments SET waiting_on = jsonb_set(waiting_on, '{reason}', '""')
 WHERE status = 'active' AND waiting_on ->> 'kind' = 'approval' AND starts_with(waiting_on ->> 'reason', 'Waiting for approval: ');
