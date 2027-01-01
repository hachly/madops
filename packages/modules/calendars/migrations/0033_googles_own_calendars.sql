-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE public.calendar_objects
   SET data = data || jsonb_build_object(
         'calendars', jsonb_path_query_array(data, '$.calendars[*] ? (!(@.id like_regex "@group\\.v\\.calendar\\.google\\.com$"))'),
         'busy', jsonb_path_query_array(data, '$.busy[*] ? (!(@.calendarId like_regex "@group\\.v\\.calendar\\.google\\.com$"))')),
       version = version + 1
 WHERE kind = 'calendar-connection'
   AND jsonb_path_exists(data, '$.calendars[*] ? (@.id like_regex "@group\\.v\\.calendar\\.google\\.com$")');
