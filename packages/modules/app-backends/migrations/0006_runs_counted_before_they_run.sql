-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE app_backend_runs DROP CONSTRAINT app_backend_runs_status_check;
ALTER TABLE app_backend_runs ADD CONSTRAINT app_backend_runs_status_check CHECK (status IN ('running', 'ok', 'error', 'timeout'));
GRANT UPDATE (status, metered_ms) ON app_backend_runs TO mados_app;
