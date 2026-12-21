-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

INSERT INTO engine.due_tools (tool, why, planned_by, planned_by_kinds) VALUES
  ('sites.domains.check-upload', 'Check DNS and certificate status for a domain connected during Site upload.',
   '{sites.projects.upload,sites.domains.check-upload}', '{}');
