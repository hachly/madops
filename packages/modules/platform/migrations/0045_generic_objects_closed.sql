-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

REVOKE INSERT, UPDATE, DELETE ON platform_objects FROM mados_app;
GRANT UPDATE (updated_at) ON platform_objects TO mados_app;
