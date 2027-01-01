-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.sites_share_open(p_token text) RETURNS jsonb
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  v_share public.sites_shares%ROWTYPE;
  v_name text;
  v_type text;
  v_files jsonb;
  v_forms jsonb;
  v_banner jsonb;
BEGIN
  IF NOT permissions.caller_may_tool('sites.projects.copy') THEN
    RAISE EXCEPTION 'only a caller who may copy a project opens a share link' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_token IS NULL OR length(p_token) NOT BETWEEN 40 AND 200 THEN
    RETURN NULL;
  END IF;
  SELECT * INTO v_share FROM public.sites_shares WHERE token_hash = sha256(convert_to(p_token, 'UTF8'));
  IF NOT FOUND OR NOT tenancy.sub_account_live(v_share.account_id, v_share.sub_account_id) THEN
    RETURN NULL;
  END IF;
  IF NOT v_share.is_on THEN
    RETURN jsonb_build_object('on', false);
  END IF;
  SELECT p.name, p.type, v.files, p.settings->'consentBanner' INTO v_name, v_type, v_files, v_banner
    FROM public.sites_projects p
    JOIN public.sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version
   WHERE p.sub_account_id = v_share.sub_account_id AND p.account_id = v_share.account_id AND p.id = v_share.project_id
     AND p.deleted_at IS NULL AND p.purged_at IS NULL AND (p.purge_at IS NULL OR p.purge_at > now());
  IF NOT FOUND THEN
    RETURN NULL;
  END IF;
  SELECT coalesce(jsonb_agg(jsonb_build_object('id', f.id, 'kind', f.kind, 'name', f.name, 'draft', f.draft)), '[]'::jsonb) INTO v_forms
    FROM public.sites_forms f
    JOIN public.sites_projects fp ON fp.sub_account_id = f.sub_account_id AND fp.account_id = f.account_id AND fp.id = f.project_id
   WHERE f.sub_account_id = v_share.sub_account_id AND f.account_id = v_share.account_id
     AND fp.deleted_at IS NULL AND fp.purged_at IS NULL
     AND strpos(v_files::text, f.id::text) > 0;
  RETURN jsonb_build_object('on', true, 'name', v_name, 'type', v_type, 'files', v_files, 'forms', v_forms)
    || CASE WHEN v_banner IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('banner', v_banner) END;
END
$$;
