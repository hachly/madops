-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.calendars_setup(a uuid, s uuid)
  RETURNS TABLE (calendar boolean, "googleCalendar" boolean, "calendarIssues" integer)
  LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
  AS $$
    SELECT count(*) FILTER (WHERE c.kind = 'calendar') > 0,
           bool_or(c.data->>'status' = 'connected') FILTER (WHERE c.kind = 'calendar-connection' AND c.data->>'provider' IN ('google','google-meet')),
           count(*) FILTER (WHERE c.kind = 'calendar-connection' AND c.data->>'status' IN ('broken','disconnected'))::int
      FROM public.calendar_objects c WHERE c.account_id = a AND c.sub_account_id = s AND c.deleted_at IS NULL
       AND c.kind IN ('calendar','calendar-connection')
$$;
REVOKE ALL ON FUNCTION public.calendars_setup(uuid,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.calendars_setup(uuid,uuid) TO mados_app;

CREATE FUNCTION public.cloud_calendars(ids uuid[])
  RETURNS TABLE (id uuid, calendar boolean, "googleCalendar" boolean, "calendarIssues" integer)
  LANGUAGE plpgsql STABLE SECURITY DEFINER
  SET search_path = pg_catalog, pg_temp
  AS $$
BEGIN
  PERFORM tenancy.require_cloud_operator();
  RETURN QUERY
    SELECT p.id, f.calendar, f."googleCalendar", f."calendarIssues"
      FROM tenancy.cloud_subs(ids) p CROSS JOIN LATERAL public.calendars_setup(p.account_id, p.id) f;
END
$$;
REVOKE ALL ON FUNCTION public.cloud_calendars(uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.cloud_calendars(uuid[]) TO mados_app;
