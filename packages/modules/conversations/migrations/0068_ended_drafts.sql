-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE conversation_drafts
  ADD COLUMN draft_id uuid NOT NULL DEFAULT gen_random_uuid(),
  ADD COLUMN ended uuid[] NOT NULL DEFAULT '{}',
  ADD COLUMN addresses jsonb;
COMMENT ON COLUMN conversation_drafts.draft_id IS 'The draft the words are now. Its page makes the id, a new one once the words before it were sent.';
COMMENT ON COLUMN conversation_drafts.ended IS 'The last 50 drafts of this User here that were sent, the newest first: none of them is saved or sent again.';
COMMENT ON COLUMN conversation_drafts.addresses IS 'Where the draft goes, as its writer left it: channel, to, cc, bcc, from and subject, and the savedAt of the words it was kept with. Null when nobody chose.';
GRANT DELETE ON conversation_drafts TO mados_app;
