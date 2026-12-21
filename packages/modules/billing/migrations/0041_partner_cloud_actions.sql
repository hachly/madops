-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE
-- contract: none. Older servers ignore the added changeId in the response.

CREATE OR REPLACE FUNCTION partners.cloud_pair(a text, site text, token uuid)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE
  me uuid:=tenancy.account_id();
  change_id uuid;
  changed boolean:=a IS DISTINCT FROM 'read';
  cfg jsonb:=(SELECT data FROM partners.settings WHERE id);
  enabled boolean:=coalesce(cfg->>'mode' IN ('cloud','both')
    AND cfg->>'cloudUrl' ~ '^https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[^[:space:]]*)?$',false);
  eligible boolean:=coalesce(cfg->>'mode' IN ('local','both') AND EXISTS(
    SELECT FROM partners.partners WHERE account_id=me AND status='active'),false);
BEGIN
  IF NOT (partners.permissions() ? 'owner') OR NOT EXISTS(
       SELECT FROM public.accounts WHERE id=me AND kind='agency' AND closed_at IS NULL AND purged_at IS NULL)
     OR NOT permissions.caller_may_tool(CASE WHEN a='read' THEN 'accounts.partner-cloud.get'
       ELSE 'accounts.partner-cloud.update' END) THEN
    RAISE EXCEPTION 'Agency Owner required' USING ERRCODE='42501';
  END IF;
  IF a IN ('request','approve') AND NOT coalesce(site ~ '^https://[a-z0-9.-]+(:[0-9]+)?$',false) THEN
    RAISE EXCEPTION 'An HTTPS origin is required';
  END IF;
  IF a='request' AND enabled THEN
    INSERT INTO partners.cloud_requests(account_id,origin,cloud_url)
      VALUES(me,site,cfg->>'cloudUrl') ON CONFLICT(account_id) DO UPDATE
      SET id=gen_random_uuid(),origin=excluded.origin,cloud_url=excluded.cloud_url;
  ELSIF a='disconnect' THEN
    DELETE FROM partners.cloud_requests WHERE account_id=me;
    changed:=FOUND;
  ELSIF a='approve' AND eligible AND token IS NOT NULL THEN
    INSERT INTO partners.cloud_approvals(id,partner_id,origin) VALUES(token,me,site);
  ELSIF a='revoke' AND token IS NOT NULL THEN
    UPDATE partners.cloud_approvals SET revoked_at=now()
      WHERE partner_id=me AND id=token AND revoked_at IS NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'Unknown approval'; END IF;
  ELSIF a IS DISTINCT FROM 'read' THEN
    RAISE EXCEPTION 'Connection not available' USING ERRCODE='42501';
  END IF;
  IF changed THEN
    INSERT INTO partners.history(actor_account,actor,action,data)
      VALUES(me,tenancy.principal_id(),'cloud.'||a,jsonb_build_object('origin',CASE WHEN a IN ('request','approve') THEN site END))
      RETURNING id INTO change_id;
  END IF;
  RETURN jsonb_build_object('changeId',change_id,'enabled',enabled,'eligible',eligible,
    'request',(SELECT jsonb_build_object('id',id,'origin',origin) FROM partners.cloud_requests
             WHERE enabled AND account_id=me AND cloud_url=cfg->>'cloudUrl'),
    'approvals',coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'origin',origin) ORDER BY origin,id)
             FROM partners.cloud_approvals WHERE partner_id=me AND revoked_at IS NULL),'[]'::jsonb));
END $$;
REVOKE ALL ON FUNCTION partners.cloud_pair(text,text,uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION partners.cloud_pair(text,text,uuid) TO mados_app;
