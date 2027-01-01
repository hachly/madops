-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.reporting_forget_erased_facts() RETURNS trigger
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_id text := NEW.contact_id::text;
BEGIN
  PERFORM 1 FROM public.metric_facts f
   WHERE f.sub_account_id = NEW.sub_account_id AND f.account_id = NEW.account_id
     AND (f.contact_id = NEW.contact_id OR pg_catalog.strpos(f.id, v_id) > 0 OR pg_catalog.strpos(f.dims::text, v_id) > 0)
   ORDER BY f.metric COLLATE "C", f.id COLLATE "C" FOR UPDATE;
  UPDATE public.metric_facts f SET contact_id = NULL, dims = public.reporting_dims_unnamed(f.dims, NEW.contact_id, true), updated_at = pg_catalog.now()
   WHERE f.sub_account_id = NEW.sub_account_id AND f.account_id = NEW.account_id AND f.contact_id = NEW.contact_id;
  UPDATE public.metric_facts f SET dims = public.reporting_dims_unnamed(f.dims, NEW.contact_id, false),
         id = pg_catalog.replace(f.id, v_id, pg_catalog.gen_random_uuid()::text), updated_at = pg_catalog.now()
   WHERE f.sub_account_id = NEW.sub_account_id AND f.account_id = NEW.account_id
     AND (pg_catalog.strpos(f.id, v_id) > 0 OR pg_catalog.strpos(f.dims::text, v_id) > 0);
  RETURN NULL;
END
$$;
