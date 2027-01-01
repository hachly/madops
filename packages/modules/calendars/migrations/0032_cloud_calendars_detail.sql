-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.cloud_calendars_detail(ids uuid[])
  RETURNS TABLE (id uuid, "calendarDoneAt" timestamptz, "calendarStartedAt" timestamptz, "googleCalendarDoneAt" timestamptz, "googleCalendarStartedAt" timestamptz)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, c.done, c.done, c.google_done, c.google_started
      FROM tenancy.cloud_subs(ids) p
      CROSS JOIN LATERAL (
        SELECT min(x.created_at) FILTER (WHERE x.kind = 'calendar') AS done,
               min(x.created_at) FILTER (WHERE x.kind = 'calendar-connection' AND x.data->>'provider' IN ('google','google-meet') AND x.data->>'status' = 'connected') AS google_done,
               min(x.created_at) FILTER (WHERE x.kind = 'calendar-connection' AND x.data->>'provider' IN ('google','google-meet')) AS google_started
          FROM public.calendar_objects x WHERE x.account_id = p.account_id AND x.sub_account_id = p.id AND x.deleted_at IS NULL AND x.kind IN ('calendar','calendar-connection')
      ) c;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_calendars_detail(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_calendars_detail(uuid[]) TO mados_app;
