-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.contact_erase(p_sub_account uuid, p_account uuid, p_contact uuid, OUT erased timestamptz, OUT record_version bigint)
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_shared record;
  v_files uuid[];
  v_keys text[];
BEGIN
  IF t.account_id IS NULL THEN
    IF NOT pg_catalog.pg_has_role(session_user, 'mados_migrator', 'USAGE') THEN
      RAISE EXCEPTION 'A Contact is erased only by contacts.erase in its Sub-account.' USING ERRCODE = '42501';
    END IF;
  ELSIF t.sub_account_id IS NULL OR t.sub_account_id IS DISTINCT FROM p_sub_account OR t.account_id IS DISTINCT FROM p_account
        OR NOT permissions.caller_may_tool('contacts.erase') THEN
    RAISE EXCEPTION 'A Contact is erased only by contacts.erase in its Sub-account.' USING ERRCODE = '42501';
  END IF;
  PERFORM 1 FROM public.contacts c
   WHERE c.sub_account_id = p_sub_account AND c.account_id = p_account AND c.id = p_contact AND c.erased_at IS NULL
     FOR UPDATE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'No Contact to erase: it is not in this Sub-account, or it is erased already.' USING ERRCODE = 'no_data_found';
  END IF;

  UPDATE public.contacts SET first_name = 'Erased', last_name = NULL, email = NULL, phone = NULL, emails = '[]', phones = '[]', handles = '[]',
         type = 'lead', city = NULL, company_name = NULL, date_of_birth = NULL, photo_file_id = NULL, address = NULL, time_zone = NULL,
         source = NULL, dnd = '{}', erased_at = now()
   WHERE sub_account_id = p_sub_account AND account_id = p_account AND id = p_contact
   RETURNING erased_at INTO erased;
  DELETE FROM public.contact_values WHERE sub_account_id = p_sub_account AND account_id = p_account AND contact_id = p_contact;
  DELETE FROM public.contact_scores WHERE sub_account_id = p_sub_account AND account_id = p_account AND contact_id = p_contact;
  DELETE FROM public.contact_score_events WHERE sub_account_id = p_sub_account AND account_id = p_account AND contact_id = p_contact;
  SELECT * INTO v_shared FROM public.record_erase_shared(p_sub_account, p_account, p_contact);
  WITH gone AS (
    UPDATE public.owned_files o SET name = 'erased', deleted_at = coalesce(o.deleted_at, now()), version = o.version + 1
     WHERE o.sub_account_id = p_sub_account AND o.account_id = p_account AND o.id IN (
       SELECT d.file_id FROM public.contact_data_exports d WHERE d.sub_account_id = p_sub_account AND d.account_id = p_account AND d.contact_id = p_contact
       UNION ALL
       SELECT e.file_id FROM public.contact_exports e
        WHERE e.sub_account_id = p_sub_account AND e.account_id = p_account AND e.contact_ids @> ARRAY[p_contact] AND e.file_id IS NOT NULL)
     RETURNING o.id, o.storage_key)
  SELECT coalesce(array_agg(id), '{}'), coalesce(array_agg(storage_key), '{}') INTO v_files, v_keys FROM gone;
  IF cardinality(v_keys) > 0 THEN
    UPDATE public.record_file_blobs SET content = '\x'::bytea
     WHERE sub_account_id = p_sub_account AND account_id = p_account AND storage_key = ANY (v_keys);
  END IF;
  INSERT INTO public.contact_erasures (sub_account_id, account_id, contact_id, object_ids)
  VALUES (p_sub_account, p_account, p_contact, v_shared.erased_ids || v_files);
  record_version := v_shared.record_version;
END
$$;
REVOKE ALL ON FUNCTION public.contact_erase(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.contact_erase(uuid, uuid, uuid) TO mados_app;

CREATE FUNCTION public.contact_addresses(c public.contacts) RETURNS text[]
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, public, pg_temp
  AS $$
  SELECT coalesce(array_agg(DISTINCT a.address), '{}') FROM (
    SELECT lower(btrim(e.value)) FROM (
      SELECT c.email AS value UNION ALL SELECT x ->> 'value' FROM jsonb_array_elements(c.emails) x) e
    UNION ALL
    SELECT n.digits FROM (
      SELECT c.phone AS value UNION ALL SELECT x ->> 'value' FROM jsonb_array_elements(c.phones) x) p
     CROSS JOIN LATERAL (SELECT regexp_replace(p.value, '\D', '', 'g') AS whole) w
     CROSS JOIN LATERAL (VALUES (w.whole),
       (ltrim(regexp_replace(w.whole, '^(1|7|2[07]|3[0-469]|4[013-9]|5[1-8]|6[0-6]|8[1246]|9[0-58]|(2[1-689]|3[578]|42|5[09]|6[7-9]|8[035789]|9[679])\d)', ''), '0'))) n(digits)
  ) a(address)
   WHERE char_length(a.address) > 5 OR a.address LIKE '%@%'
$$;
REVOKE ALL ON FUNCTION public.contact_addresses(public.contacts) FROM PUBLIC;

CREATE FUNCTION public.contact_answers_hold(p_answers jsonb, p_addresses text[]) RETURNS boolean
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
  SELECT EXISTS (
    SELECT 1 FROM jsonb_each_text(p_answers) a
     WHERE lower(btrim(a.value, E' \t\r\n')) = ANY (p_addresses)
        OR ltrim(regexp_replace(replace(a.value, '(0)', ''), '\D', '', 'g'), '0') = ANY (p_addresses))
$$;
REVOKE ALL ON FUNCTION public.contact_answers_hold(jsonb, text[]) FROM PUBLIC;
