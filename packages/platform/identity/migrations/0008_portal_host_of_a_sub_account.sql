-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE identity.hosts ADD COLUMN sub_account_id uuid;
ALTER TABLE identity.hosts ADD CONSTRAINT hosts_sub_account_is_a_portal CHECK (sub_account_id IS NULL OR kind = 'portal');
ALTER TABLE identity.hosts ADD CONSTRAINT hosts_sub_account FOREIGN KEY (sub_account_id, account_id) REFERENCES public.sub_accounts (id, account_id);

INSERT INTO tenancy.move_rules (relation, rule, why) VALUES
  ('identity.hosts', 'dropped', 'A portal domain''s sign-in host is made again for the Account the Sub-account moves to.');

CREATE FUNCTION identity.host_place(p_host text)
  RETURNS TABLE (account_id uuid, brand_id uuid, kind text, sub_account_id uuid)
  LANGUAGE sql STABLE
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT h.account_id, h.brand_id, h.kind, h.sub_account_id FROM identity.hosts h
    WHERE h.host = p_host AND h.removed_at IS NULL
  $$;
REVOKE ALL ON FUNCTION identity.host_place(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION identity.host_place(text) TO mados_app;
