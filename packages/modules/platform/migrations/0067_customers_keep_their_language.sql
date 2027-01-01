-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

DO $$
BEGIN
  IF to_regclass('public.sub_account_user_roles') IS NULL OR to_regclass('public.account_user_roles') IS NULL THEN
    RETURN;
  END IF;
  INSERT INTO public.platform_objects (account_id, id, sub_account_id, kind, data)
  SELECT s.account_id,
         (substr(k.hash, 1, 8) || '-' || substr(k.hash, 9, 4) || '-8' || substr(k.hash, 14, 3) || '-' || substr('89ab', ('x' || substr(k.hash, 17, 1))::bit(4)::int % 4 + 1, 1) || substr(k.hash, 18, 3) || '-' || substr(k.hash, 21, 12))::uuid,
         s.id, 'setting', jsonb_build_object('key', 'general.language', 'value', o.language)
    FROM public.sub_accounts s
    CROSS JOIN LATERAL (SELECT encode(sha256(convert_to('setting' || chr(10) || s.account_id || chr(10) || s.id || chr(10) || 'general.language', 'UTF8')), 'hex') AS hash) k
    CROSS JOIN LATERAL (
      SELECT p.data ->> 'language' AS language
        FROM (
          SELECT r.user_id, 0 AS rank, r.assigned_at FROM public.sub_account_user_roles r WHERE r.sub_account_id = s.id AND r.account_id = s.account_id AND r.built_in = 'owner'
          UNION ALL
          SELECT r.user_id, 1 AS rank, r.assigned_at FROM public.account_user_roles r WHERE r.account_id = s.account_id AND r.built_in = 'owner'
        ) w
        JOIN public.users u ON u.account_id = s.account_id AND u.id = w.user_id AND u.deactivated_at IS NULL
        JOIN public.platform_objects p ON p.account_id = s.account_id AND p.kind = 'preferences' AND p.user_id = w.user_id AND p.sub_account_id IS NULL AND p.deleted_at IS NULL
       WHERE p.data ->> 'language' IS NOT NULL
       ORDER BY w.rank, w.assigned_at, w.user_id
       LIMIT 1
    ) o
   WHERE o.language !~* '^en'
     AND NOT EXISTS (
       SELECT 1 FROM public.platform_objects x
        WHERE x.account_id = s.account_id AND x.kind = 'setting' AND x.deleted_at IS NULL AND x.data ->> 'key' = 'general.language'
          AND (x.sub_account_id = s.id OR x.sub_account_id IS NULL)
     )
  ON CONFLICT (account_id, id) DO UPDATE SET data = EXCLUDED.data, deleted_at = NULL, version = platform_objects.version + 1, updated_at = now();
END
$$;
