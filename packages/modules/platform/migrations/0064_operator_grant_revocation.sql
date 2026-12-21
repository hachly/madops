-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION tenancy.end_cloud_refresh(p_account uuid, p_operator text, p_service text) RETURNS void
  LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  UPDATE identity.refresh_chains r SET ended_at = now()
    FROM identity.mcp_clients c, identity.subjects s
   WHERE r.account_id = p_account AND r.ended_at IS NULL
     AND s.account_id = r.account_id AND s.subject = r.subject AND s.user_id::text = p_operator
     AND c.account_id = r.account_id AND c.host = r.host AND c.client_id = r.client_id AND c.service_client_id = p_service;
END
$$;
REVOKE ALL ON FUNCTION tenancy.end_cloud_refresh(uuid, text, text) FROM PUBLIC, mados_app;

CREATE OR REPLACE FUNCTION public.platform_grant_put(p_id uuid, p_sub_account_id uuid, p_user_id uuid, p_data jsonb, p_deleted boolean, p_remove boolean)
  RETURNS SETOF public.platform_objects
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v public.platform_objects;
  v_found boolean;
  v_place uuid;
  v_xact xid8 := pg_current_xact_id_if_assigned();
BEGIN
  IF t.account_id IS NULL OR p_id IS NULL THEN
    RAISE EXCEPTION 'a Grant is written inside a tenant transaction, by its id' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.principal_kind = 'operator' AND t.on_behalf_of IS NULL AND t.account_id = tenancy.install_account_id()
     AND t.sub_account_id IS NULL AND p_sub_account_id IS NULL AND NOT p_deleted AND NOT p_remove THEN
    RETURN QUERY
      UPDATE public.platform_objects o
         SET data = p_data, version = o.version + 1, updated_at = now()
       WHERE o.account_id = t.account_id AND o.id = p_id AND o.kind = 'grant' AND o.sub_account_id IS NULL AND o.deleted_at IS NULL
         AND o.user_id::text = t.principal_id AND o.data->>'sponsorId' = t.principal_id
         AND o.data->>'status' = 'active' AND p_data = o.data || '{"status":"revoked"}'::jsonb
         AND EXISTS (SELECT 1 FROM public.users u WHERE u.account_id = o.account_id AND u.id = o.user_id AND u.deactivated_at IS NULL)
      RETURNING o.*;
    IF FOUND THEN
      UPDATE identity.front_tokens SET revoked_at = now() WHERE account_id = t.account_id AND grant_id = p_id AND revoked_at IS NULL;
      IF p_id = (SELECT o.id FROM public.platform_objects o
                  WHERE o.account_id = t.account_id AND o.kind = 'grant' AND o.user_id::text = t.principal_id
                    AND o.data->>'clientId' = p_data->>'clientId' ORDER BY o.created_at DESC LIMIT 1) THEN
        PERFORM tenancy.end_cloud_refresh(t.account_id, t.principal_id, p_data->>'clientId');
      END IF;
    END IF;
    RETURN;
  END IF;
  IF v_xact IS NULL OR NOT EXISTS (
    SELECT 1 FROM tenancy.call_claims c
     WHERE c.backend = pg_backend_pid() AND c.xact = v_xact AND c.place = tenancy.claim_place(t)
       AND c.tool IN ('grants.create', 'grants.update', 'grants.revoke', 'grants.confirm', 'send-limits.set', 'users.remove')
       AND permissions.caller_may_tool(c.tool)
  ) THEN
    RAISE EXCEPTION 'a Grant is written only by the tools that give, narrow, confirm and revoke Grants' USING ERRCODE = 'insufficient_privilege';
  END IF;
  SELECT * INTO v FROM public.platform_objects o WHERE o.account_id = t.account_id AND o.id = p_id FOR UPDATE;
  v_found := FOUND;
  IF v_found AND v.kind <> 'grant' THEN
    RAISE EXCEPTION 'object % is not a Grant', p_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_place := CASE WHEN v_found THEN v.sub_account_id ELSE p_sub_account_id END;
  IF (v_place = ANY (t.sub_account_ids) OR (v_place IS NULL AND t.sub_account_id IS NULL)) IS NOT TRUE THEN
    RAISE EXCEPTION 'this transaction does not reach the place of Grant %', p_id USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF coalesce(p_remove, false) THEN
    DELETE FROM public.platform_objects o WHERE o.account_id = t.account_id AND o.id = p_id;
    RETURN;
  END IF;
  IF p_data IS NULL OR jsonb_typeof(p_data) <> 'object' THEN
    RAISE EXCEPTION 'a Grant needs its data' USING ERRCODE = 'invalid_parameter_value';
  END IF;
  IF v_found THEN
    RETURN QUERY
      UPDATE public.platform_objects o
         SET data = p_data, deleted_at = CASE WHEN coalesce(p_deleted, false) THEN coalesce(o.deleted_at, now()) END,
             version = o.version + 1, updated_at = now()
       WHERE o.account_id = t.account_id AND o.id = p_id
      RETURNING o.*;
  ELSE
    IF t.account_id = tenancy.install_account_id() AND t.principal_kind = 'user' AND t.principal_id = p_user_id::text THEN
      PERFORM tenancy.end_cloud_refresh(t.account_id, t.principal_id, p_data->>'clientId');
    END IF;
    RETURN QUERY
      INSERT INTO public.platform_objects AS o (account_id, id, sub_account_id, kind, user_id, data, deleted_at)
      VALUES (t.account_id, p_id, p_sub_account_id, 'grant', p_user_id, p_data, CASE WHEN coalesce(p_deleted, false) THEN now() END)
      RETURNING o.*;
  END IF;
END
$$;
