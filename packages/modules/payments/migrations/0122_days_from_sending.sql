-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE payments.invoices ADD COLUMN days_from date;
COMMENT ON COLUMN payments.invoices.days_from IS
  'The day an invoice went out with a due date that had passed and that staff kept: reminders and late fees wait the days it gave from then. NULL: they count from its due dates.';
GRANT UPDATE (days_from) ON payments.invoices TO mados_app;
