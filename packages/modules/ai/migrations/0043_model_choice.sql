-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE ai_calls ADD COLUMN item text;
ALTER TABLE ai_voice_calls ADD COLUMN item text, ADD COLUMN voice jsonb;
ALTER TABLE ai_own_keys
  ADD COLUMN models jsonb,
  ADD COLUMN models_at timestamptz,
  ADD COLUMN text_model text,
  ADD COLUMN thinking text;
