-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE campaigns ADD COLUMN sent_to integer CHECK (sent_to >= 0), ADD COLUMN sent_of integer CHECK (sent_of >= sent_to);
