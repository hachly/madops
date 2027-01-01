-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

ALTER TABLE campaign_targets ADD COLUMN read_at timestamptz;
UPDATE campaign_targets SET read_at = now() WHERE read_at IS NULL;

CREATE FUNCTION public.marketing_forgotten_post(p_row jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE
  SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT CASE WHEN p_row IS NULL THEN NULL ELSE
      (CASE WHEN jsonb_typeof(p_row -> 'content' -> 'text') = 'string' THEN jsonb_set(p_row, '{content,text}', '""'::jsonb) ELSE p_row END)
      || CASE WHEN p_row ? 'figures' THEN '{"figures": {}}'::jsonb ELSE '{}'::jsonb END END
  $$;
REVOKE ALL ON FUNCTION public.marketing_forgotten_post(jsonb) FROM PUBLIC;

CREATE FUNCTION public.marketing_forget_lines(p_account uuid, p_label text, p_campaigns uuid[]) RETURNS integer
  LANGUAGE plpgsql
  SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  t tenancy.tenant := tenancy.current();
  v_lines integer := 0;
  v_count integer;
BEGIN
  IF t.principal_kind IS DISTINCT FROM 'system' OR t.account_id IS NULL OR t.sub_account_id IS NULL THEN
    RAISE EXCEPTION 'only the platform''s jobs forget a network''s data in the Activity log' USING ERRCODE = 'insufficient_privilege';
  END IF;

  UPDATE public.activity_log_lines l
     SET before = public.marketing_forgotten_post(l.before),
         after = public.marketing_forgotten_post(l.after)
   WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'campaign'
     AND l.record_id IN (
       SELECT c.id FROM public.campaigns c
        WHERE c.account_id = t.account_id AND c.sub_account_id = t.sub_account_id AND c.id = ANY (coalesce(p_campaigns, '{}'))
          AND c.outside AND coalesce(c.content ->> 'text', '') = '' AND c.figures = '{}'::jsonb);
  GET DIAGNOSTICS v_count = ROW_COUNT;
  v_lines := v_lines + v_count;

  IF p_account IS NOT NULL AND p_label IS NOT NULL THEN
    UPDATE public.activity_log_lines l
       SET before = CASE WHEN l.before ? 'name' THEN jsonb_set(l.before, '{name}', to_jsonb(p_label)) ELSE l.before END,
           after = CASE WHEN l.after ? 'name' THEN jsonb_set(l.after, '{name}', to_jsonb(p_label)) ELSE l.after END
     WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'social-account' AND l.record_id = p_account
       AND EXISTS (
         SELECT 1 FROM public.social_accounts a
          WHERE a.account_id = t.account_id AND a.sub_account_id = t.sub_account_id AND a.id = p_account AND a.status <> 'connected' AND a.name = p_label);
    GET DIAGNOSTICS v_count = ROW_COUNT;
    v_lines := v_lines + v_count;
  END IF;

  RETURN v_lines;
END
$$;
REVOKE ALL ON FUNCTION public.marketing_forget_lines(uuid, text, uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.marketing_forget_lines(uuid, text, uuid[]) TO mados_app;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('social-accounts.forget', 'What a network that keeps its data only so long answered for a disconnected social account, forgotten.', '{social-accounts.disconnect,social.posts.sync}');
