-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE conversation_history (
  sub_account_id uuid NOT NULL,
  account_id uuid NOT NULL,
  id uuid NOT NULL,
  contact_id uuid NOT NULL,
  import_id uuid NOT NULL,
  source text NOT NULL CHECK (char_length(source) <= 300),
  source_id text NOT NULL CHECK (char_length(source_id) <= 300),
  kind text NOT NULL CHECK (kind IN ('message', 'call', 'voicemail')),
  direction text NOT NULL CHECK (direction IN ('inbound', 'outbound')),
  channel text NOT NULL,
  from_address text,
  to_addresses text[] NOT NULL DEFAULT '{}',
  cc text[] NOT NULL DEFAULT '{}',
  bcc text[] NOT NULL DEFAULT '{}',
  subject text,
  body text NOT NULL DEFAULT '',
  html text,
  status text NOT NULL,
  call jsonb,
  at timestamptz NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (sub_account_id, account_id, id),
  UNIQUE (sub_account_id, account_id, source, source_id),
  FOREIGN KEY (sub_account_id, account_id) REFERENCES sub_accounts (id, account_id)
);
COMMENT ON TABLE conversation_history IS 'What an import brought of a Contact''s past messages and calls. Only readers that ask for it show it; nothing that waits, answers, sends or counts reads it.';
CREATE INDEX conversation_history_of_contact ON conversation_history (sub_account_id, account_id, contact_id, at DESC, id DESC);
CREATE INDEX conversation_history_of_import ON conversation_history (sub_account_id, account_id, import_id);
ALTER TABLE conversation_history ENABLE ROW LEVEL SECURITY;
ALTER TABLE conversation_history FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON conversation_history TO mados_migrator USING (true) WITH CHECK (true);
CREATE POLICY app_in_scope ON conversation_history TO mados_app
  USING (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()))
  WITH CHECK (account_id = tenancy.account_id() AND sub_account_id = ANY (tenancy.sub_account_ids()));
GRANT SELECT, INSERT, UPDATE, DELETE ON conversation_history TO mados_app;

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('public.conversation_history', 'moves', 'The Sub-account''s imported messages and calls go with its Contacts.');
INSERT INTO tenancy.merge_rules (relation, col, rule, why) VALUES
  ('public.conversation_history', 'contact_id', 'moves', 'What an import brought of this person''s messages and calls.');
INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('public.conversation_history', 'contact_id', 'module', 'conversations.erasures deletes them with their recordings; a call whose recording proves a consent keeps no names or numbers.');
