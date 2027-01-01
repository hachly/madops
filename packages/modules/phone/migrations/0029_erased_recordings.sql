-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

CREATE FUNCTION public.phone_erased_calls() RETURNS TABLE (sub_account_id uuid, account_id uuid, id uuid)
  LANGUAGE plpgsql STABLE
  SET search_path = pg_catalog, public, pg_temp
  AS $$
BEGIN
  RETURN QUERY SELECT o.sub_account_id, o.account_id, o.id
    FROM public.contact_erasures e
    JOIN phone.objects o ON o.account_id = e.account_id AND o.sub_account_id = e.sub_account_id AND o.kind = 'call' AND o.data ->> 'contactId' = e.contact_id::text
   WHERE (o.data ->> 'endedAt' IS NOT NULL OR o.created_at <= now() - interval '1 day')
     AND NOT EXISTS (
       SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(o.data -> 'legs') = 'array' THEN o.data -> 'legs' ELSE '[]' END) l
         JOIN public.contacts c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id <> e.contact_id AND c.erased_at IS NULL
          AND (c.phone = l ->> 'to' OR c.phones @> jsonb_build_array(jsonb_build_object('value', l ->> 'to')))
        WHERE l ->> 'kind' IN ('transfer', 'participant', 'forward'))
     AND NOT EXISTS (
       SELECT 1 FROM public.owned_files f JOIN public.consent_entries n ON n.account_id = f.account_id AND lower(n.evidence ->> 'recordingFileId') = f.id::text
        WHERE f.sub_account_id = o.sub_account_id AND f.account_id = o.account_id AND f.owner_kind = 'phone-call-recording' AND f.owner_id = o.id);
END
$$;
REVOKE ALL ON FUNCTION public.phone_erased_calls() FROM PUBLIC;
COMMENT ON FUNCTION public.phone_erased_calls() IS 'The calls that are over and were with an erased Contact alone: their recordings go, here and at the carrier.';

UPDATE tenancy.erase_rules SET why = why || ' The recordings of those calls go within the hour, unless another Contact was on the call or it proves another''s consent.'
 WHERE relation = 'phone.objects' AND col = 'data';
