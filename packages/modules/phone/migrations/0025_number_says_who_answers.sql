-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION phone.answering(p_account_id uuid, p_sub_account_id uuid, p_id uuid, p_data jsonb) RETURNS jsonb
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  voicemail constant jsonb := '{"kind": "voicemail"}';
  was constant jsonb := p_data -> 'routing';
  routing jsonb := was;
  has_hours constant boolean := jsonb_typeof(was -> 'hours') = 'object';
  agents jsonb;
  menu jsonb;
  pool_ring jsonb;
  told jsonb;
  onward jsonb;
  forwards text;
BEGIN
  IF jsonb_typeof(was) IS DISTINCT FROM 'object'
     OR coalesce(was -> 'ring' ? 'first', false) AND (jsonb_typeof(was -> 'outsideHours') IS DISTINCT FROM 'object' OR was -> 'outsideHours' ? 'first') THEN
    RETURN p_data;
  END IF;

  agents := '[]';
  IF to_regclass('public.ai_agents') IS NOT NULL THEN
    SELECT coalesce(jsonb_agg(jsonb_build_object('kind', 'agent', 'agentId', a.id) ORDER BY a.created_at, a.id), '[]') INTO agents
      FROM public.ai_agents a
      LEFT JOIN public.ai_agent_versions v
        ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
     WHERE a.account_id = p_account_id AND a.sub_account_id = p_sub_account_id AND a.deleted_at IS NULL
       AND p_id = ANY (a.channel_account_ids)
       AND (a.draft -> 'voice' -> 'on' = 'true' OR v.definition -> 'voice' -> 'on' = 'true');
  END IF;

  IF coalesce(was -> 'ring' ? 'first', false) THEN
    IF agents <> '[]' AND has_hours THEN
      routing := jsonb_set(routing, '{outsideHours}', coalesce(nullif(routing -> 'outsideHours', 'null'), voicemail) || jsonb_build_object('first', agents));
    END IF;
    RETURN jsonb_set(p_data, '{routing}', routing);
  END IF;

  SELECT jsonb_build_object('kind', 'menu', 'ivrId', m.id) INTO menu
    FROM phone.objects m
   WHERE m.account_id = p_account_id AND m.sub_account_id IS NOT DISTINCT FROM p_sub_account_id AND m.kind = 'ivr' AND m.deleted_at IS NULL
     AND m.data ->> 'numberId' = p_id::text AND jsonb_typeof(m.data -> 'live') = 'object' AND m.data -> 'answers' IS DISTINCT FROM 'false'
   ORDER BY (m.data -> 'answers' = 'true') IS TRUE DESC, m.created_at, m.id
   LIMIT 1;

  SELECT p.data -> 'ring' INTO pool_ring
    FROM phone.objects p
   WHERE p.account_id = p_account_id AND p.sub_account_id IS NOT DISTINCT FROM p_sub_account_id AND p.kind = 'pool' AND p.deleted_at IS NULL
     AND p.data -> 'numberIds' ? p_id::text
   ORDER BY p.created_at, p.id
   LIMIT 1;
  IF jsonb_typeof(pool_ring) = 'object' THEN
    routing := jsonb_set(routing, '{ring}', pool_ring);
  END IF;

  forwards := p_data -> 'forwarding' ->> 'when';
  onward := CASE WHEN coalesce(p_data -> 'forwarding' ->> 'to', '') <> '' THEN jsonb_build_object('kind', 'number', 'number', p_data -> 'forwarding' -> 'to') END;

  IF onward IS NOT NULL AND forwards = 'always' THEN
    told := CASE was -> 'ring' ->> 'kind' WHEN 'user' THEN jsonb_build_array(was -> 'ring' -> 'userId') WHEN 'users' THEN was -> 'ring' -> 'userIds' END;
    routing := jsonb_set(routing, '{ring}', onward || CASE WHEN told IS NULL THEN '{}' ELSE jsonb_build_object('told', told) END);
    IF has_hours THEN
      routing := jsonb_set(routing, '{outsideHours}', onward);
    END IF;
    menu := NULL;
  END IF;

  IF agents <> '[]' OR menu IS NOT NULL THEN
    routing := jsonb_set(routing, '{ring}', coalesce(nullif(routing -> 'ring', 'null'), voicemail)
      || jsonb_build_object('first', agents || CASE WHEN menu IS NULL THEN '[]' ELSE jsonb_build_array(menu) END));
  END IF;
  IF agents <> '[]' AND has_hours THEN
    routing := jsonb_set(routing, '{outsideHours}', coalesce(nullif(routing -> 'outsideHours', 'null'), voicemail) || jsonb_build_object('first', agents));
  END IF;

  IF onward IS NOT NULL AND (forwards = 'unanswered' OR agents <> '[]') THEN
    routing := jsonb_set(routing, '{unanswered}', CASE
      WHEN coalesce(was -> 'unanswered' ->> 'kind', 'voicemail') = 'voicemail' OR was -> 'unanswered' = onward THEN onward
      ELSE (was -> 'unanswered') || jsonb_build_object('first', jsonb_build_array(onward))
    END);
  END IF;

  RETURN jsonb_set(p_data, '{routing}', routing);
END
$$;
REVOKE ALL ON FUNCTION phone.answering FROM PUBLIC;
GRANT EXECUTE ON FUNCTION phone.answering TO mados_app;
