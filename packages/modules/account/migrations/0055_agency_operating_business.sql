-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE public.accounts ADD COLUMN operating_business_id uuid;
ALTER TABLE public.accounts ADD FOREIGN KEY (operating_business_id, id) REFERENCES public.sub_accounts (id, account_id);

CREATE OR REPLACE FUNCTION accounts_creation_answer(p_answer jsonb) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_made uuid := tenancy.created_account();
  v_from uuid := tenancy.created_from();
  v_brand uuid;
  v_name text;
  v_business uuid;
BEGIN
  IF v_made IS NULL OR v_from IS NULL OR p_answer IS NULL OR jsonb_typeof(p_answer) <> 'object' THEN
    RAISE EXCEPTION 'only the transaction that created an Account keeps its answer' USING ERRCODE = 'insufficient_privilege';
  END IF;
  UPDATE public.account_creations c SET answer = p_answer WHERE c.account_id = v_from AND c.id = v_made AND c.answer IS NULL;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'the answer of this Account''s creation is kept already' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT b.id, a.name INTO v_brand, v_name
    FROM public.accounts a JOIN public.brands b ON b.account_id = a.id AND b.is_default
    JOIN public.account_creations c ON c.account_id = v_from AND c.id = a.id AND c.made_by = 'signup'
   WHERE a.id = v_made AND a.kind = 'agency';
  IF FOUND THEN
    IF tenancy.account_id() IS DISTINCT FROM v_made THEN
      RAISE EXCEPTION 'enter the new agency before opening its business' USING ERRCODE = 'insufficient_privilege';
    END IF;
    v_business := gen_random_uuid();
    INSERT INTO public.sub_accounts (id, account_id, brand_id, name) VALUES (v_business, v_made, v_brand, v_name);
    INSERT INTO public.client_settings (sub_account_id, account_id) VALUES (v_business, v_made);
    UPDATE public.accounts SET operating_business_id = v_business WHERE id = v_made;
  END IF;
END
$$;
CREATE FUNCTION account_keep_operating_business() RETURNS trigger
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF EXISTS (SELECT 1 FROM public.accounts a WHERE a.id = OLD.account_id AND a.operating_business_id = OLD.id AND a.closed_at IS NULL) THEN
    RAISE EXCEPTION 'The agency’s own business stays active with its Account.' USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION account_keep_operating_business() FROM PUBLIC;
CREATE TRIGGER account_keep_operating_business BEFORE UPDATE OF paused_at, deleted_at ON public.sub_accounts
  FOR EACH ROW WHEN ((OLD.paused_at IS NULL AND NEW.paused_at IS NOT NULL) OR (OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL))
  EXECUTE FUNCTION account_keep_operating_business();
