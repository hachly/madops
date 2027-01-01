-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.phone_erase(p_sub_account uuid, p_account uuid, p_contacts uuid[]) RETURNS void
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
DECLARE
  v_ids uuid[];
BEGIN
  WITH blanked AS (
    UPDATE phone.objects o SET version = o.version + 1, key = CASE WHEN o.kind = 'lookup' THEN NULL ELSE o.key END,
           data = CASE o.kind WHEN 'text-forward' THEN o.data || '{"contactName": null, "body": ""}' WHEN 'text-reply' THEN o.data || '{"name": null, "body": ""}'
             ELSE CASE WHEN n.number ~ '^\+\d{7,}$' THEN replace(o.data::text, n.number, '')::jsonb ELSE o.data END
               || CASE WHEN o.kind = 'call' THEN '{"segments": [], "summary": null, "notes": null}'::jsonb ELSE '{}' END END
      FROM phone.objects t, LATERAL (SELECT CASE WHEN t.kind = 'lookup' THEN t.data ->> 'phone' WHEN t.data ->> 'direction' = 'inbound' THEN t.data ->> 'from' ELSE t.data ->> 'to' END AS number) n
     WHERE t.account_id = p_account AND t.sub_account_id = p_sub_account AND t.kind IN ('call', 'lookup', 'drop', 'text-forward', 'text-reply')
       AND t.data ->> 'contactId' = ANY (p_contacts::text[])
       AND NOT (t.kind = 'text-reply' AND t.data ->> 'status' = 'asked')
       AND NOT (t.kind = 'call' AND t.data ->> 'endedAt' IS NULL AND t.created_at > now() - interval '1 day')
       AND o.account_id = t.account_id AND o.id = t.id
    RETURNING o.id)
  SELECT coalesce(array_agg(id), '{}') INTO v_ids FROM blanked;
  UPDATE phone.objects o SET version = o.version + 1, data = jsonb_set(o.data, '{choices}', (
      SELECT jsonb_agg(CASE WHEN c.one ->> 'contactId' = ANY (p_contacts::text[]) THEN c.one || '{"name": "Erased"}' ELSE c.one END ORDER BY c.at) FROM jsonb_array_elements(o.data -> 'choices') WITH ORDINALITY c(one, at)))
   WHERE o.account_id = p_account AND o.sub_account_id = p_sub_account AND o.kind = 'text-reply' AND jsonb_typeof(o.data -> 'choices') = 'array'
     AND EXISTS (SELECT 1 FROM jsonb_array_elements(o.data -> 'choices') c WHERE c ->> 'contactId' = ANY (p_contacts::text[]));
  PERFORM public.contact_erased_lines(p_sub_account, p_account, v_ids);
END
$$;
REVOKE ALL ON FUNCTION public.phone_erase(uuid, uuid, uuid[]) FROM PUBLIC;

CREATE FUNCTION public.phone_forget_erased() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  PERFORM public.phone_erase(NEW.sub_account_id, NEW.account_id, ARRAY[NEW.contact_id]);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION public.phone_forget_erased() FROM PUBLIC;

INSERT INTO tenancy.erase_rules (relation, col, rule, why) VALUES
  ('phone.objects', 'data', 'cleared', 'Phone empties the number, names and words of the Contact''s own calls, lookups, voicemail drops and forwarded texts; time, length and cost stay. What names no Contact stays: a number can be somebody else''s.');

SELECT public.phone_erase(sub_account_id, account_id, array_agg(contact_id)) FROM contact_erasures GROUP BY sub_account_id, account_id;

CREATE TRIGGER phone_forget_erased AFTER INSERT ON public.contact_erasures
  FOR EACH ROW EXECUTE FUNCTION public.phone_forget_erased();
