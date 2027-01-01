-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE OR REPLACE FUNCTION public.calendars_setup(a uuid, s uuid)
  RETURNS TABLE (calendar boolean, "googleCalendar" boolean, "calendarIssues" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT count(*) FILTER (WHERE c.kind = 'calendar' AND c.data->>'active' = 'true' AND c.data->>'published' = 'true'
             AND (coalesce(c.data#>'{assignment,userIds}', '[]') = '[]' OR EXISTS (
               SELECT 1 FROM public.users u WHERE u.account_id = a AND u.deactivated_at IS NULL AND c.data#>'{assignment,userIds}' ? u.id::text
                 AND (u.reach = 'all' OR (u.reach = 'chosen' AND EXISTS (SELECT 1 FROM public.user_reach r WHERE r.sub_account_id = s AND r.account_id = a AND r.user_id = u.id)))))) > 0,
           bool_or(c.data->>'status' = 'connected') FILTER (WHERE c.kind = 'calendar-connection' AND c.data->>'provider' IN ('google','google-meet')),
           count(*) FILTER (WHERE c.kind = 'calendar-connection' AND c.data->>'status' IN ('broken','disconnected'))::int
      FROM public.calendar_objects c WHERE c.account_id = a AND c.sub_account_id = s AND c.deleted_at IS NULL
       AND c.kind IN ('calendar','calendar-connection')
$$;
