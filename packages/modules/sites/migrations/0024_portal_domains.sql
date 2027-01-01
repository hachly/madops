-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE sites_domains ADD COLUMN purpose text NOT NULL DEFAULT 'site' CHECK (purpose IN ('site', 'portal'));
ALTER TABLE sites_domains ALTER COLUMN project_id DROP NOT NULL;
ALTER TABLE sites_domains ADD CONSTRAINT sites_domains_project_of_a_site CHECK ((purpose = 'site') = (project_id IS NOT NULL));
ALTER TABLE sites_domains ADD CONSTRAINT sites_domains_portal_on_its_host CHECK (purpose = 'site' OR root_mode IS DISTINCT FROM 'redirect-to-www');

CREATE FUNCTION public.sites_portal_host_retire(p_domain uuid) RETURNS void
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_host text;
BEGIN
  IF t.sub_account_id IS NULL OR NOT (permissions.caller_may_tool('sites.domains.remove') OR permissions.caller_may_tool('sites.domains.suspend')) THEN
    RAISE EXCEPTION 'only the call removing or suspending a portal domain retires its sign-in host' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT d.host INTO v_host FROM public.sites_domains d
   WHERE d.sub_account_id = t.sub_account_id AND d.account_id = t.account_id AND d.id = p_domain
     AND d.purpose = 'portal' AND d.status IN ('removed', 'suspended');
  IF v_host IS NULL THEN
    RETURN;
  END IF;
  DELETE FROM identity.clients c USING identity.hosts h
   WHERE h.account_id = t.account_id AND h.sub_account_id = t.sub_account_id AND h.host = v_host AND h.removed_at IS NULL
     AND c.account_id = h.account_id AND c.brand_id = h.brand_id AND c.host = h.host;
  UPDATE identity.hosts SET removed_at = now()
   WHERE account_id = t.account_id AND sub_account_id = t.sub_account_id AND host = v_host AND removed_at IS NULL;
END
$$;
REVOKE ALL ON FUNCTION public.sites_portal_host_retire(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.sites_portal_host_retire(uuid) TO mados_app;

CREATE OR REPLACE FUNCTION recovery.sites_apply(p_entry jsonb) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_account uuid := (p_entry ->> 'accountId')::uuid;
  v_ref jsonb := coalesce(p_entry -> 'ref', '{}'::jsonb);
  v_at timestamptz := coalesce((p_entry ->> 'at')::timestamptz, now());
  v_domain public.sites_domains%ROWTYPE;
BEGIN
  IF v_ref ->> 'domainId' IS NULL THEN
    RETURN;
  END IF;
  CASE p_entry ->> 'eventType'
    WHEN 'sites.domain.removed' THEN
      UPDATE public.sites_domains
         SET status = 'removed', certificate = NULL, deleted_at = v_at, version = version + 1, updated_at = greatest(updated_at, v_at)
       WHERE account_id = v_account AND id = (v_ref ->> 'domainId')::uuid AND status <> 'removed';
    WHEN 'sites.domain.suspended' THEN
      UPDATE public.sites_domains
         SET status = 'suspended', suspended_reason = coalesce(nullif(v_ref ->> 'reason', ''), suspended_reason, 'Suspended after an abuse report.'),
             version = version + 1, updated_at = greatest(updated_at, v_at)
       WHERE account_id = v_account AND id = (v_ref ->> 'domainId')::uuid AND status IN ('pending', 'verified');
    ELSE
      RETURN;
  END CASE;
  SELECT * INTO v_domain FROM public.sites_domains WHERE account_id = v_account AND id = (v_ref ->> 'domainId')::uuid;
  IF FOUND AND v_domain.purpose = 'portal' AND v_domain.status IN ('removed', 'suspended') THEN
    DELETE FROM identity.clients c USING identity.hosts h
     WHERE h.account_id = v_account AND h.sub_account_id = v_domain.sub_account_id AND h.host = v_domain.host AND h.removed_at IS NULL
       AND c.account_id = h.account_id AND c.brand_id = h.brand_id AND c.host = h.host;
    UPDATE identity.hosts SET removed_at = v_at
     WHERE account_id = v_account AND sub_account_id = v_domain.sub_account_id AND host = v_domain.host AND removed_at IS NULL;
  END IF;
END
$$;
REVOKE ALL ON FUNCTION recovery.sites_apply(jsonb) FROM PUBLIC;
