-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.marketing_forget_review_lines(p_reviews uuid[], p_profiles uuid[]) RETURNS integer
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
    RAISE EXCEPTION 'only the platform''s jobs forget a review site''s content in the Activity log' USING ERRCODE = 'insufficient_privilege';
  END IF;

  UPDATE public.activity_log_lines l
     SET before = CASE WHEN l.before IS NULL THEN NULL ELSE l.before || '{"body": "", "author": "", "reply_body": null}'::jsonb END,
         after = CASE WHEN l.after IS NULL THEN NULL ELSE l.after || '{"body": "", "author": "", "reply_body": null}'::jsonb END
   WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'review'
     AND l.record_id IN (
       SELECT r.id FROM public.reviews r
        WHERE r.account_id = t.account_id AND r.sub_account_id = t.sub_account_id AND r.id = ANY (coalesce(p_reviews, '{}'))
          AND r.source_id IS NOT NULL AND r.body = '' AND r.author = '' AND r.removed_at IS NOT NULL);
  GET DIAGNOSTICS v_count = ROW_COUNT;
  v_lines := v_lines + v_count;

  UPDATE public.activity_log_lines l
     SET before = CASE WHEN l.before IS NULL THEN NULL ELSE l.before || '{"details": {}}'::jsonb END,
         after = CASE WHEN l.after IS NULL THEN NULL ELSE l.after || '{"details": {}}'::jsonb END
   WHERE l.account_id = t.account_id AND l.sub_account_id = t.sub_account_id AND l.record_kind = 'business-profile'
     AND l.record_id IN (
       SELECT p.id FROM public.business_profiles p
        WHERE p.account_id = t.account_id AND p.sub_account_id = t.sub_account_id AND p.id = ANY (coalesce(p_profiles, '{}'))
          AND p.details = '{}'::jsonb);
  GET DIAGNOSTICS v_count = ROW_COUNT;
  RETURN v_lines + v_count;
END
$$;
REVOKE ALL ON FUNCTION public.marketing_forget_review_lines(uuid[], uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.marketing_forget_review_lines(uuid[], uuid[]) TO mados_app;

INSERT INTO engine.due_tools (tool, why, planned_by) VALUES
  ('review-sources.forget', 'What a review site that keeps its content only so long answered for a disconnected location, forgotten.', '{review-sources.disconnect,review-sources.connect}');
