-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION engine.publish_version(
  p_workflow uuid, p_id uuid, p_definition jsonb, p_trigger text, p_role jsonb, p_user uuid
) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = engine, pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_user text := CASE
    WHEN t.principal_kind = 'user' AND t.on_behalf_of IS NULL THEN t.principal_id
    WHEN t.principal_kind IN ('connected-assistant', 'in-app-assistant', 'routine') THEN t.on_behalf_of
  END;
  v_step_user text := CASE WHEN t.principal_kind = 'workflow-ai-step' THEN t.on_behalf_of END;
  v_built text;
  v_role uuid;
  v_found boolean := false;
  v_authority jsonb;
  v_tools jsonb;
  v_kept engine.workflow_version;
  v_module text;
  v_action text;
  v_kind text;
  v_app jsonb;
  v_holder text := v_user;
BEGIN
  IF t.account_id IS NULL THEN
    RAISE EXCEPTION 'publishing runs inside a tenant transaction' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.principal_kind = 'system' AND t.principal_id = 'triggers' THEN
    IF t.sub_account_id IS NULL THEN
      RAISE EXCEPTION 'the platform keeps a publisher only in a Sub-account' USING ERRCODE = 'insufficient_privilege';
    END IF;
    SELECT * INTO v_kept FROM engine.workflow_version w
     WHERE w.account_id = t.account_id AND w.sub_account_id = t.sub_account_id AND w.workflow_id = p_workflow AND w.retired_at IS NULL
     ORDER BY w.version DESC LIMIT 1;
    IF NOT FOUND OR v_kept.grant_revoked_at IS NOT NULL THEN
      RAISE EXCEPTION 'only a live version''s publisher is kept' USING ERRCODE = 'insufficient_privilege';
    END IF;
    SELECT r.module, r.action INTO v_module, v_action FROM public.tool_rights r WHERE r.tool = 'workflows.publish' AND r.own;
    IF NOT FOUND
       OR NOT permissions.role_allows(CASE WHEN v_kept.publisher_role ->> 'builtIn' IN ('owner', 'admin', 'user') THEN v_kept.publisher_role ->> 'builtIn' END,
                                     CASE WHEN v_kept.publisher_role ->> 'roleId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (v_kept.publisher_role ->> 'roleId')::uuid END,
                                     t.account_id, v_module, v_action)
       OR (jsonb_typeof(v_kept.publisher_role -> 'grant') = 'object' AND v_kept.publisher_role -> 'grant' -> 'tools' IS DISTINCT FROM to_jsonb('all'::text)
           AND NOT permissions.tools_take(ARRAY(SELECT jsonb_array_elements_text(CASE WHEN jsonb_typeof(v_kept.publisher_role -> 'grant' -> 'tools') = 'array' THEN v_kept.publisher_role -> 'grant' -> 'tools' ELSE '[]'::jsonb END)), v_module, v_action)) THEN
      RAISE EXCEPTION 'the kept publisher may no longer publish Workflows' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF (p_role ->> 'builtIn') IS DISTINCT FROM (v_kept.publisher_role ->> 'builtIn')
       OR (p_role ->> 'roleId') IS DISTINCT FROM (v_kept.publisher_role ->> 'roleId')
       OR (p_role -> 'grant' ->> 'kind') IS DISTINCT FROM (v_kept.publisher_role -> 'grant' ->> 'kind')
       OR (p_role -> 'grant' ->> 'id') IS DISTINCT FROM (v_kept.publisher_role -> 'grant' ->> 'id')
       OR p_user IS DISTINCT FROM v_kept.publisher_user_id THEN
      RAISE EXCEPTION 'a version keeps its publisher''s own Role, User and Grant' USING ERRCODE = 'insufficient_privilege';
    END IF;
    RETURN engine.publish(t.sub_account_id, t.account_id, p_workflow, p_id, p_definition, p_trigger, v_kept.publisher_role, v_kept.publisher_user_id);
  END IF;
  IF NOT permissions.caller_may_tool('workflows.publish') THEN
    RAISE EXCEPTION 'only a caller who may publish Workflows publishes a version' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF t.principal_kind = 'app' THEN
    SELECT o.kind, o.data INTO v_kind, v_app FROM public.platform_objects o
     WHERE o.account_id = t.account_id AND o.id = t.principal_id::uuid AND o.kind IN ('key', 'app') AND o.deleted_at IS NULL;
    v_holder := coalesce(v_app ->> 'approvedBy', CASE v_kind WHEN 'key' THEN v_app ->> 'createdBy' ELSE v_app ->> 'installedBy' END);
  END IF;
  IF (v_app ->> 'cappedByRoleId') IS NOT NULL THEN
    v_role := (v_app ->> 'cappedByRoleId')::uuid;
    v_found := true;
  ELSIF v_holder IS NOT NULL THEN
    IF v_holder !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
      RAISE EXCEPTION 'the publisher is not a User' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF t.sub_account_id IS NOT NULL THEN
      SELECT r.built_in, r.role_id INTO v_built, v_role FROM public.sub_account_user_roles r
       WHERE r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.user_id = v_holder::uuid;
      v_found := FOUND;
    END IF;
    IF NOT v_found THEN
      SELECT r.built_in, r.role_id INTO v_built, v_role FROM public.account_user_roles r
       WHERE r.account_id = t.account_id AND r.user_id = v_holder::uuid;
      v_found := FOUND;
    END IF;
  ELSE
    SELECT c.built_in, c.role_id INTO v_built, v_role FROM tenancy.caller_role() c;
    v_found := FOUND;
  END IF;
  IF NOT v_found OR (v_built IS NULL AND v_role IS NULL) THEN
    RAISE EXCEPTION 'only a caller with a Role here publishes a workflow' USING ERRCODE = 'insufficient_privilege';
  END IF;
  v_authority := CASE WHEN v_built IS NOT NULL THEN jsonb_build_object('builtIn', v_built) ELSE jsonb_build_object('roleId', v_role) END;
  IF t.principal_kind IN ('connected-assistant', 'in-app-assistant', 'routine') THEN
    SELECT CASE WHEN g.tools IS NULL THEN to_jsonb('all'::text) ELSE to_jsonb(g.tools) END INTO v_tools
      FROM tenancy.claimed_grant() g WHERE g.id = t.principal_id;
    v_authority := v_authority || jsonb_build_object('grant', jsonb_build_object('kind', t.principal_kind, 'id', t.principal_id, 'tools', coalesce(v_tools, '[]'::jsonb)));
  ELSIF t.principal_kind = 'app' THEN
    SELECT CASE WHEN v_kind = 'key' AND v_app ->> 'kind' = 'master' THEN to_jsonb('all'::text) ELSE jsonb_agg(r.tool ORDER BY r.tool) END INTO v_tools
      FROM public.tool_rights r
     WHERE r.own AND CASE v_kind WHEN 'key' THEN coalesce(jsonb_exists(v_app -> 'rights' -> r.module, r.action), false)
                                 ELSE coalesce(jsonb_exists(v_app -> 'scopes', r.module || '.' || r.action), false) END;
    v_authority := v_authority || jsonb_build_object('grant', jsonb_build_object('kind', 'app', 'id', t.principal_id, 'tools', coalesce(v_tools, '[]'::jsonb)));
  ELSIF t.principal_kind = 'workflow-ai-step' THEN
    SELECT CASE WHEN w.tools IS NULL THEN to_jsonb('all'::text) ELSE to_jsonb(w.tools) END INTO v_tools
      FROM permissions.workflow_role() w;
    v_authority := v_authority || jsonb_build_object('grant', jsonb_build_object('kind', t.principal_kind, 'id', t.principal_id, 'tools', coalesce(v_tools, '[]'::jsonb)));
    IF v_step_user IS NOT NULL AND v_step_user !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
      RAISE EXCEPTION 'the publisher is not a User' USING ERRCODE = 'insufficient_privilege';
    END IF;
    v_user := v_step_user;
  END IF;
  IF (p_role ->> 'builtIn') IS DISTINCT FROM (v_authority ->> 'builtIn')
     OR (p_role ->> 'roleId') IS DISTINCT FROM (v_authority ->> 'roleId')
     OR (p_role -> 'grant' ->> 'kind') IS DISTINCT FROM (v_authority -> 'grant' ->> 'kind')
     OR (p_role -> 'grant' ->> 'id') IS DISTINCT FROM (v_authority -> 'grant' ->> 'id')
     OR p_user::text IS DISTINCT FROM v_user THEN
    RAISE EXCEPTION 'a workflow is published with its publisher''s own Role, User and Grant' USING ERRCODE = 'insufficient_privilege';
  END IF;
  RETURN engine.publish(t.sub_account_id, t.account_id, p_workflow, p_id, p_definition, p_trigger, v_authority,
                        CASE WHEN v_user IS NULL THEN NULL ELSE v_user::uuid END);
END
$$;
