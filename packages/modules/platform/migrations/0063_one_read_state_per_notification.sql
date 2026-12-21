-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE platform_notification_reads r SET sub_account_id = n.sub_account_id
  FROM (SELECT account_id, id, sub_account_id FROM platform_notifications
        UNION ALL SELECT account_id, id, sub_account_id FROM platform_inbox) n
 WHERE n.account_id = r.account_id AND n.id = r.notification_id AND r.sub_account_id IS DISTINCT FROM n.sub_account_id;

GRANT EXECUTE ON FUNCTION permissions.caller_user() TO mados_app;

DO $$
DECLARE
  v_own text := 'account_id = (SELECT tenancy.account_id()) AND user_id = (SELECT permissions.caller_user())
    AND (EXISTS (SELECT FROM public.platform_notifications n
                  WHERE n.account_id = platform_notification_reads.account_id AND n.id = platform_notification_reads.notification_id
                    AND n.user_id = platform_notification_reads.user_id AND n.sub_account_id IS NULL)
      OR EXISTS (SELECT FROM public.platform_inbox n
                  WHERE n.account_id = platform_notification_reads.account_id AND n.id = platform_notification_reads.notification_id
                    AND n.user_id = platform_notification_reads.user_id AND n.sub_account_id IS NULL))';
BEGIN
  EXECUTE format('CREATE POLICY app_read_own_account_notice ON public.platform_notification_reads FOR SELECT TO mados_app USING (%s)', v_own);
  EXECUTE format('CREATE POLICY app_add_own_account_notice ON public.platform_notification_reads FOR INSERT TO mados_app WITH CHECK (sub_account_id IS NULL AND %s)', v_own);
  EXECUTE format('CREATE POLICY app_change_own_account_notice ON public.platform_notification_reads FOR UPDATE TO mados_app USING (%s) WITH CHECK (sub_account_id IS NULL AND %s)', v_own, v_own);
  EXECUTE format('CREATE POLICY app_remove_own_account_notice ON public.platform_notification_reads FOR DELETE TO mados_app USING (%s)', v_own);
END
$$;
