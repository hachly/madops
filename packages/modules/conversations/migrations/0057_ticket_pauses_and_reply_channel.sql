-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE tickets
  ADD COLUMN paused_minutes integer CHECK (paused_minutes >= 0),
  ADD COLUMN mailbox_ids uuid[] NOT NULL DEFAULT '{}';

ALTER TABLE conversations ADD COLUMN reply_channel text CHECK (reply_channel IN ('sms', 'email'));
