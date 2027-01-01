-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO engine.scheduled_event (sub_account_id, account_id, key, type, record_kind, record_id, data, run_at, tool)
SELECT d.sub_account_id, d.account_id, 'payments.document-expiry:' || d.id, 'payments.document-expiry-due', 'document', d.id,
       jsonb_build_object('documentId', d.id), greatest((d.expires_on + 1)::timestamp AT TIME ZONE 'UTC', now() + interval '15 minutes'), 'payments.documents.reminders.run'
  FROM payments.documents d WHERE d.status = 'sent' AND d.expires_on >= current_date - 1 AND d.deleted_at IS NULL
ON CONFLICT (sub_account_id, account_id, key) DO NOTHING;
