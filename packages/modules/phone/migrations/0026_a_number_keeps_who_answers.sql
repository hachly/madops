-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION phone.keep_answering(p_ids uuid[]) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, pg_temp
  AS $$
DECLARE
  one record;
  now_read jsonb;
  side text;
BEGIN
  FOR one IN
    SELECT account_id, sub_account_id, id, data FROM phone.objects
     WHERE account_id = tenancy.account_id() AND id = ANY (p_ids) AND kind = 'number' AND jsonb_typeof(data -> 'routing') = 'object'
       AND (NOT coalesce(data -> 'routing' -> 'ring' ? 'first', false)
            OR jsonb_typeof(data -> 'routing' -> 'outsideHours') = 'object' AND NOT data -> 'routing' -> 'outsideHours' ? 'first')
     ORDER BY id FOR UPDATE
  LOOP
    now_read := phone.answering(one.account_id, one.sub_account_id, one.id, one.data);
    FOREACH side IN ARRAY ARRAY['ring', 'outsideHours'] LOOP
      IF jsonb_typeof(now_read -> 'routing' -> side) = 'object' THEN
        now_read := jsonb_set(now_read, ARRAY['routing', side], '{"first": []}'::jsonb || (now_read -> 'routing' -> side));
      END IF;
    END LOOP;
    UPDATE phone.objects SET data = now_read, version = version + 1 WHERE account_id = one.account_id AND id = one.id;
  END LOOP;
END
$$;
REVOKE ALL ON FUNCTION phone.keep_answering FROM PUBLIC;
GRANT EXECUTE ON FUNCTION phone.keep_answering TO mados_app;
