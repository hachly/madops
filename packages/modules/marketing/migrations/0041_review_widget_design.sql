-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE review_widgets
  ADD COLUMN design jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(design) = 'object' AND pg_column_size(design) <= 16384),
  ADD COLUMN is_default boolean NOT NULL DEFAULT false;

ALTER TABLE review_widgets DROP CONSTRAINT review_widgets_layout_check;
ALTER TABLE review_widgets ADD CONSTRAINT review_widgets_layout_check
  CHECK (layout IN ('list', 'grid', 'masonry', 'carousel', 'slider', 'badge', 'classic'));
