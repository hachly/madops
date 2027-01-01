-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.settings ADD COLUMN reminders_since timestamptz;

UPDATE engine.due_tools SET planned_by = planned_by || '{payments.settings.update}'
  WHERE tool = 'payments.invoices.reminders.run' AND NOT 'payments.settings.update' = ANY (planned_by);
