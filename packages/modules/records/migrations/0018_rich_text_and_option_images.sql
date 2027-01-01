-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE field_definitions DROP CONSTRAINT IF EXISTS field_definitions_type_check;
ALTER TABLE field_definitions ADD CONSTRAINT field_definitions_type_check CHECK (type IN ('text', 'long-text', 'number', 'money', 'date', 'checkbox', 'single-choice',
  'multiple-choice', 'phone', 'email', 'link', 'file', 'calculated', 'datetime', 'users', 'rich-text'));
ALTER TABLE field_definitions ADD COLUMN option_images jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(option_images) = 'object');
