-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE channel_handles ADD COLUMN typed_known boolean NOT NULL DEFAULT false;
COMMENT ON COLUMN channel_handles.typed_known IS 'A website chat whose visitor typed the address of a Contact already there. False on chats linked before this column, which nobody marked.';
