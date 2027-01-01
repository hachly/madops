-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION engine.move_send_contacts(p_module text, p_ids uuid[], p_contact uuid) RETURNS SETOF uuid
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
BEGIN
  IF p_contact IS NULL THEN
    RAISE EXCEPTION 'a queued send keeps a Contact: it is never moved to none' USING ERRCODE = '42501';
  END IF;
  IF NOT EXISTS (
    SELECT 1 FROM public.records r
     WHERE r.account_id = tenancy.account_id() AND r.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
       AND r.kind = 'contact' AND r.id = p_contact
  ) THEN
    RAISE EXCEPTION 'that is no Contact of this place: a queued send moves only to a Contact of its own Sub-account' USING ERRCODE = '42501';
  END IF;
  RETURN QUERY
  UPDATE engine.dispatch d
     SET contact_id = p_contact
   WHERE d.account_id = tenancy.account_id() AND d.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
     AND d.module = p_module AND d.id = ANY (p_ids)
     AND d.contact_id IS NOT NULL AND d.contact_id IS DISTINCT FROM p_contact
     AND EXISTS (SELECT 1 FROM public.records r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.kind = 'contact' AND r.id = p_contact)
  RETURNING d.id;
END
$$;

REVOKE ALL ON FUNCTION engine.move_send_contacts(text, uuid[], uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION engine.move_send_contacts(text, uuid[], uuid) TO mados_app;
