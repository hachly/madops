-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE workflow_attention ADD COLUMN open jsonb NOT NULL DEFAULT '{}';
UPDATE workflow_attention SET open = jsonb_build_object(step_id, 'workflow-stopped:' || workflow_id) WHERE step_id IS NOT NULL;
