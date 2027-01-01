-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.estimates
  ADD COLUMN opportunity_id uuid,
  ADD COLUMN deposit jsonb CHECK (deposit IS NULL OR jsonb_typeof(deposit) = 'object'),
  ADD COLUMN sent_channels text[] NOT NULL DEFAULT '{}';

ALTER TABLE payments.invoices ADD COLUMN sent_channels text[] NOT NULL DEFAULT '{}';
GRANT INSERT (sent_channels), UPDATE (sent_channels) ON payments.invoices TO mados_app;

UPDATE engine.due_tools SET planned_by = '{payments.invoices.send,payments.estimates.respond}', planned_by_kinds = '{visitor,member}'
  WHERE tool = 'payments.invoices.reminders.run';
