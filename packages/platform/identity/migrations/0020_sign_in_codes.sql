-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE TABLE identity.sign_in_codes (
  account_id uuid NOT NULL,
  code_sha256 text NOT NULL CHECK (code_sha256 ~ '^[0-9a-f]{64}$'),
  user_id uuid NOT NULL,
  signed_in_at timestamptz NOT NULL,
  PRIMARY KEY (account_id, code_sha256),
  FOREIGN KEY (account_id, user_id) REFERENCES public.users (account_id, id) ON DELETE CASCADE
);
CREATE INDEX sign_in_codes_by_age ON identity.sign_in_codes (signed_in_at);
ALTER TABLE identity.sign_in_codes ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.sign_in_codes FORCE ROW LEVEL SECURITY;
CREATE POLICY migrator_all ON identity.sign_in_codes TO mados_migrator USING (true) WITH CHECK (true);
REVOKE ALL ON identity.sign_in_codes FROM PUBLIC;

INSERT INTO secrets.plain_columns (relation, column_name, why, bearer) VALUES
  ('identity.sign_in_codes', 'code_sha256', 'The SHA-256 of the code a finished sign-in gives an app to redeem once; the code itself is kept nowhere.', false);
