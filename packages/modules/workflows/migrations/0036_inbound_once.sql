-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflow_inbound_requests
  ADD COLUMN once_key text,
  DROP CONSTRAINT workflow_inbound_requests_outcome_check,
  ADD CONSTRAINT workflow_inbound_requests_outcome_check CHECK (outcome IN ('accepted', 'no-contact', 'rate-limited', 'repeated'));
CREATE UNIQUE INDEX workflow_inbound_requests_once ON workflow_inbound_requests (sub_account_id, account_id, workflow_id, trigger_id, once_key) WHERE once_key IS NOT NULL;
GRANT UPDATE (once_key) ON workflow_inbound_requests TO mados_app;
